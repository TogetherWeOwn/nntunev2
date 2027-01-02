use mb_import_validate::Table;
use std::io::{Read, Write};
use std::path::PathBuf;
use std::process::{Command, Output, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};

const VALID_ARTIST: &str =
    "652b9a5c-ee58-41f5-bb9e-b0d0a5a7c9d1\tThe Band\tBand, The\tGroup\tUS\t2024-05-01T12:00:00Z";
const BAD_UUID_ARTIST: &str = "not-a-uuid\tThe Band\tBand, The\tGroup\tUS\t2024-05-01T12:00:00Z";

static CASE_SEQ: AtomicU64 = AtomicU64::new(0);

fn scratch_dir(case: &str) -> PathBuf {
    let seq = CASE_SEQ.fetch_add(1, Ordering::SeqCst);
    let dir = std::env::temp_dir().join(format!(
        "mb-validate-exit2-{case}-{}-{seq}",
        std::process::id()
    ));
    std::fs::create_dir_all(&dir).expect("create scratch dir");
    dir
}

fn bin() -> &'static str {
    env!("CARGO_BIN_EXE_mb-validate")
}

fn run_raw(args: &[&str]) -> Output {
    Command::new(bin())
        .args(args)
        .output()
        .expect("run mb-validate binary")
}

fn assert_exit_2(output: &Output, case: &str) {
    assert_eq!(
        output.status.code(),
        Some(2),
        "{case}: expected exit code 2, got {} stderr={:?} stdout={:?}",
        output.status,
        String::from_utf8_lossy(&output.stderr),
        String::from_utf8_lossy(&output.stdout),
    );
}

fn validate_args(
    table: &str,
    input: &std::path::Path,
    valid_out: &std::path::Path,
    poison_out: &std::path::Path,
    line_offset: &str,
) -> Vec<String> {
    vec![
        "--table".to_string(),
        table.to_string(),
        "--in".to_string(),
        input.to_string_lossy().into_owned(),
        "--valid-out".to_string(),
        valid_out.to_string_lossy().into_owned(),
        "--poison-out".to_string(),
        poison_out.to_string_lossy().into_owned(),
        "--line-offset".to_string(),
        line_offset.to_string(),
    ]
}

fn run_validate_argv(argv: Vec<String>) -> Output {
    Command::new(bin())
        .args(&argv)
        .output()
        .expect("run mb-validate binary")
}

/// A new `Table` variant stops this match compiling until it is listed here.
fn next_table(table: &Table) -> Option<Table> {
    Some(match table {
        Table::Artist => Table::ReleaseGroup,
        Table::ReleaseGroup => Table::Release,
        Table::Release => Table::Recording,
        Table::Recording => Table::Track,
        Table::Track => Table::Url,
        Table::Url => Table::ArtistUrl,
        Table::ArtistUrl => Table::RecordingUrl,
        Table::RecordingUrl => Table::RecordingMusicVideo,
        Table::RecordingMusicVideo => Table::RecordingIsrc,
        Table::RecordingIsrc => Table::RecordingArtist,
        Table::RecordingArtist => Table::RecordingRedirect,
        Table::RecordingRedirect => Table::ArtistRedirect,
        Table::ArtistRedirect => return None,
    })
}

#[test]
fn usage_lists_every_table_the_parser_accepts() {
    let output = run_raw(&[]);
    assert_exit_2(&output, "no arguments");
    let usage = String::from_utf8(output.stderr).unwrap();
    let listed: Vec<&str> = usage
        .split_once("--table ")
        .and_then(|(_, rest)| rest.split_once(" --in "))
        .map(|(tables, _)| tables.split('|').collect())
        .unwrap();
    let accepted: Vec<&str> = std::iter::successors(Some(Table::Artist), next_table)
        .map(Table::as_str)
        .collect();
    assert_eq!(listed, accepted);
    for name in listed {
        assert_eq!(Table::parse(name).map(Table::as_str), Some(name));
    }
}

#[test]
fn plan_missing_or_invalid_number_exits_2() {
    let cases: &[&[&str]] = &[
        &["--plan"],
        &["--plan", "--completed", "10", "--total", "100"],
        &["--plan", "--completed", "10", "--size", "10"],
        &["--plan", "--total", "100", "--size", "10"],
        &[
            "--plan",
            "--completed",
            "abc",
            "--total",
            "100",
            "--size",
            "10",
        ],
        &[
            "--plan",
            "--completed",
            "10",
            "--total",
            "xyz",
            "--size",
            "10",
        ],
        &[
            "--plan",
            "--completed",
            "10",
            "--total",
            "100",
            "--size",
            "abc",
        ],
        &[
            "--plan",
            "--completed",
            "-1",
            "--total",
            "100",
            "--size",
            "10",
        ],
        &[
            "--plan",
            "--completed",
            "10",
            "--total",
            "100",
            "--size",
            "12x",
        ],
        &[
            "--plan",
            "--completed",
            "",
            "--total",
            "100",
            "--size",
            "10",
        ],
    ];
    for (i, args) in cases.iter().enumerate() {
        let output = run_raw(args);
        assert_exit_2(&output, &format!("plan number case {i}: {args:?}"));
    }
}

#[test]
fn plan_size_zero_exits_2() {
    for (completed, total) in [("0", "10"), ("5", "10")] {
        let args = [
            "--plan",
            "--completed",
            completed,
            "--total",
            total,
            "--size",
            "0",
        ];
        let output = run_raw(&args);
        assert_exit_2(&output, &format!("--size 0 ({completed}/{total})"));
    }
}

#[test]
fn validate_refuses_line_numbers_beyond_bigint_before_touching_outputs() {
    let dir = scratch_dir("line-number-range");
    let input = dir.join("in.tsv");
    let valid = dir.join("valid.tsv");
    let poison = dir.join("poison.tsv");
    let bytes = format!("{VALID_ARTIST}\n{BAD_UUID_ARTIST}\n");
    std::fs::write(&input, bytes).unwrap();
    let limit = i64::MAX as u64;

    let run = |table: &str, offset: u64| {
        run_validate_argv(validate_args(
            table,
            &input,
            &valid,
            &poison,
            &offset.to_string(),
        ))
    };
    let output = run("artist", limit - 2);
    assert_eq!(output.status.code(), Some(0));
    assert_eq!(output.stdout, b"valid=1 poison=1\n");
    let good_bytes = std::fs::read(&valid).unwrap();
    let poison_bytes = std::fs::read(&poison).unwrap();
    assert_eq!(
        good_bytes,
        format!("{VALID_ARTIST}\t{}\n", limit - 1).as_bytes()
    );
    assert!(poison_bytes.starts_with(format!("bad_uuid\t{limit}\t").as_bytes()));

    let assert_rejected = |output: &Output, case: &str| {
        assert_exit_2(output, case);
        assert!(output.stdout.is_empty());
        assert_eq!(std::fs::read(&valid).unwrap(), good_bytes);
        assert_eq!(std::fs::read(&poison).unwrap(), poison_bytes);
    };
    for offset in [limit - 1, u64::MAX] {
        assert_rejected(&run("artist", offset), "line number exceeds BIGINT");
    }

    std::fs::write(&input, b"").unwrap();
    let output = run("artists", u64::MAX);
    assert_rejected(&output, "unknown table");
    let usage = String::from_utf8(output.stderr).unwrap();
    let listed = usage
        .split_once("--table ")
        .and_then(|(_, rest)| rest.split_whitespace().next());
    assert_eq!(
        listed,
        Some(concat!(
            "artist|release_group|release|recording|track|url|artist_url|recording_url|",
            "recording_music_video|recording_isrc|recording_artist|recording_redirect|artist_redirect"
        )),
        "{usage}"
    );

    let output = run("artist", u64::MAX);
    assert_eq!(output.status.code(), Some(0));
    assert_eq!(output.stdout, b"valid=0 poison=0\n");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn validate_row_or_flush_write_failure_exits_2() {
    let dev_full = std::path::Path::new("/dev/full");
    if !dev_full.exists() {
        let _ = writeln!(
            std::io::stderr().lock(),
            "SKIP: /dev/full missing on this platform"
        );
        return;
    }
    let dir = scratch_dir("devfull");
    let input_path = dir.join("in.tsv");
    std::fs::write(&input_path, format!("{VALID_ARTIST}\n")).expect("write input");
    let argv = validate_args(
        "artist",
        &input_path,
        dev_full,
        &dir.join("poison.tsv"),
        "0",
    );
    assert_exit_2(&run_validate_argv(argv), "valid flush to /dev/full");
    let mut big = Vec::new();
    for _ in 0..500 {
        big.extend_from_slice(VALID_ARTIST.as_bytes());
        big.push(b'\n');
    }
    let big_path = dir.join("big.tsv");
    std::fs::write(&big_path, &big).expect("write big input");
    let argv = validate_args(
        "artist",
        &big_path,
        dev_full,
        &dir.join("poison-big.tsv"),
        "0",
    );
    assert_exit_2(&run_validate_argv(argv), "valid row write to /dev/full");
    let poison_in = dir.join("poison-in.tsv");
    std::fs::write(&poison_in, format!("{BAD_UUID_ARTIST}\n")).expect("write poison input");
    let argv = validate_args(
        "artist",
        &poison_in,
        &dir.join("valid-poison.tsv"),
        dev_full,
        "0",
    );
    assert_exit_2(&run_validate_argv(argv), "poison flush to /dev/full");
    let mut big_poison = Vec::new();
    for _ in 0..500 {
        big_poison.extend_from_slice(BAD_UUID_ARTIST.as_bytes());
        big_poison.push(b'\n');
    }
    let big_poison_path = dir.join("big-poison.tsv");
    std::fs::write(&big_poison_path, &big_poison).expect("write big poison input");
    let argv = validate_args(
        "artist",
        &big_poison_path,
        &dir.join("valid-poison-big.tsv"),
        dev_full,
        "0",
    );
    assert_exit_2(&run_validate_argv(argv), "poison row write to /dev/full");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn validate_summary_stdout_write_failure_exits_2() {
    let dev_full = std::path::Path::new("/dev/full");
    if !dev_full.exists() {
        let _ = writeln!(
            std::io::stderr().lock(),
            "SKIP: /dev/full missing on this platform"
        );
        return;
    }
    let dir = scratch_dir("summary-devfull");
    let input_path = dir.join("in.tsv");
    let valid_path = dir.join("valid.tsv");
    let poison_path = dir.join("poison.tsv");
    std::fs::write(&input_path, format!("{VALID_ARTIST}\n")).expect("write input");

    let argv = validate_args("artist", &input_path, &valid_path, &poison_path, "0");
    let ok = run_validate_argv(argv.clone());
    assert_eq!(ok.status.code(), Some(0));
    assert_eq!(ok.stdout, b"valid=1 poison=0\n");

    let full_out = std::fs::OpenOptions::new()
        .write(true)
        .open(dev_full)
        .expect("open /dev/full");
    let failed = Command::new(bin())
        .args(&argv)
        .stdout(Stdio::from(full_out))
        .output()
        .expect("run mb-validate with stdout /dev/full");
    assert_exit_2(&failed, "summary stdout to /dev/full");
    assert!(!failed.stderr.is_empty());

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn plan_broken_pipe_exits_0_and_dev_full_exits_2() {
    let mut child = Command::new(bin())
        .args([
            "--plan",
            "--completed",
            "0",
            "--total",
            "100000",
            "--size",
            "1",
        ])
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn mb-validate --plan");
    let mut stdout = child.stdout.take().expect("take stdout");
    let mut first = [0u8; 4];
    let n = stdout.read(&mut first).expect("read first chunk");
    assert!(n > 0);
    drop(stdout);
    let output = child.wait_with_output().expect("wait plan child");
    assert_eq!(
        output.status.code(),
        Some(0),
        "plan BrokenPipe must exit 0, stderr={:?}",
        String::from_utf8_lossy(&output.stderr)
    );

    let dev_full = std::path::Path::new("/dev/full");
    if !dev_full.exists() {
        return;
    }
    let full_out = std::fs::OpenOptions::new()
        .write(true)
        .open(dev_full)
        .expect("open /dev/full");
    let failed = Command::new(bin())
        .args(["--plan", "--completed", "0", "--total", "10", "--size", "5"])
        .stdout(Stdio::from(full_out))
        .output()
        .expect("run mb-validate --plan to /dev/full");
    assert_exit_2(&failed, "plan stdout to /dev/full");
}
