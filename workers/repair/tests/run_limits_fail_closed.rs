#![cfg(target_os = "linux")]

use std::fs;
use std::os::unix::fs::{DirBuilderExt, PermissionsExt};
use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Mutex, MutexGuard};
use std::time::Duration;

use nntune_core::par2::repair::{repair_with_limits, RepairLimits};

static NEXT: AtomicUsize = AtomicUsize::new(0);

// Serializes fork-based tests within this test binary; see
// velmora `crates/velmora/tests/review_support/repair.rs` for why a fork in one
// libtest thread can otherwise inherit another thread's open script fd.
static SERIAL: Mutex<()> = Mutex::new(());

struct Fixture {
    scratch: PathBuf,
    root: PathBuf,
    binary: PathBuf,
    _serial: MutexGuard<'static, ()>,
}

impl Fixture {
    fn new(script: &str) -> Self {
        let _serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        let base = std::env::var_os("PAPERCLIP_RUN_SCRATCH_DIR")
            .or_else(|| std::env::var_os("PAPERCLIP_SCRATCH_DIR"))
            .map(PathBuf::from)
            .unwrap_or_else(std::env::temp_dir);
        let mut sequence = NEXT.fetch_add(1, Ordering::Relaxed);
        let root = loop {
            let root = base.join(format!(
                "nntune-run-limits-test-{}-{sequence}",
                std::process::id()
            ));
            match fs::DirBuilder::new().mode(0o700).create(&root) {
                Ok(()) => break root,
                Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => {
                    sequence = NEXT.fetch_add(1, Ordering::Relaxed);
                }
                Err(err) => panic!("create owned test directory: {err}"),
            }
        };
        let scratch = root.join("job space");
        fs::create_dir(&scratch).expect("create job scratch dir");
        let binary = root.join("fake-par2.sh");
        fs::write(&binary, format!("#!/bin/sh\nset -eu\n{script}\n"))
            .expect("write fake par2 script");
        fs::set_permissions(&binary, fs::Permissions::from_mode(0o700))
            .expect("chmod fake par2 script");
        fs::write(scratch.join("set.par2"), b"fake binary fixture\n").expect("write par2 fixture");
        Self {
            scratch,
            root,
            binary,
            _serial,
        }
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.root);
    }
}

fn valid_limits() -> RepairLimits {
    RepairLimits {
        timeout: Duration::from_secs(2),
        max_output_bytes: 1024,
        max_workspace_bytes: 1024 * 1024,
        max_memory_bytes: 128 * 1024 * 1024,
        cpu_seconds: 1,
    }
}

fn assert_gate_rejects(
    result: nntune_core::error::Result<nntune_core::par2::repair::RepairReport>,
    context: &str,
    fixture: &Fixture,
) {
    match result {
        Err(err) => assert!(
            err.to_string()
                .contains("positive budgets within default ceilings"),
            "{context}: wrong gate message: {err}"
        ),
        Ok(report) => panic!("{context}: gate accepted, got {report:?}"),
    }
    assert!(
        !fixture.scratch.join("invoked").exists(),
        "{context}: fake binary spawned despite gate rejection"
    );
}

const SPAWN_SENTINEL: &str = "printf 'invoked' > invoked; printf 'Repair complete.\\n'";

#[test]
fn zero_timeout_is_rejected_before_spawn() {
    let f = Fixture::new(SPAWN_SENTINEL);
    let limits = RepairLimits {
        timeout: Duration::ZERO,
        ..valid_limits()
    };
    let result = repair_with_limits(
        &f.binary,
        &f.scratch,
        &[f.scratch.join("set.par2").as_path()],
        &limits,
    );
    assert_gate_rejects(result, "zero timeout", &f);
}

#[test]
fn empty_inputs_are_rejected_before_spawn() {
    let f = Fixture::new(SPAWN_SENTINEL);
    let limits = valid_limits();
    let result = repair_with_limits(&f.binary, &f.scratch, &[], &limits);
    assert_gate_rejects(result, "empty par2_files", &f);
}
