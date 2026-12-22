use nntune_core::par2::scratch::object_key_for_file_name;
use nntune_repair::contract::{
    validate_repaired_output_set, FileRole, OutputFile, RepairResult, RepairStatus, ScratchFile,
    ScratchManifest,
};

fn data_file(file_name: &str, size: u64) -> ScratchFile {
    ScratchFile {
        file_name: file_name.to_string(),
        key: object_key_for_file_name(file_name),
        size,
        role: FileRole::Data,
    }
}

fn two_data_manifest() -> ScratchManifest {
    ScratchManifest {
        staging_id: "staging-0000000000000001".to_string(),
        files: vec![
            data_file("track01.flac", 7),
            data_file("track02.flac", 9),
            ScratchFile {
                file_name: "set.par2".to_string(),
                key: object_key_for_file_name("set.par2"),
                size: 8,
                role: FileRole::Par2,
            },
        ],
    }
}

fn output(file_name: &str, size: u64) -> OutputFile {
    OutputFile {
        file_name: file_name.to_string(),
        key: object_key_for_file_name(file_name),
        size,
    }
}

fn repaired(files: Vec<OutputFile>) -> RepairResult {
    RepairResult {
        status: RepairStatus::Repaired,
        exit_code: Some(0),
        files,
        manifest_digest: String::new(),
    }
}

fn assert_rejected_502(manifest: &ScratchManifest, result: &RepairResult, context: &str) {
    match validate_repaired_output_set(manifest, result) {
        Err(err) => assert_eq!(
            (err.status, err.code),
            (502, "container_unavailable"),
            "{context}: rejection must keep the retryable 502 contract"
        ),
        Ok(()) => panic!("{context}: invalid output set was accepted"),
    }
}

#[test]
fn complete_result_covering_every_data_file_is_accepted() {
    let manifest = two_data_manifest();
    let result = repaired(vec![output("track02.flac", 9), output("track01.flac", 7)]);
    validate_repaired_output_set(&manifest, &result).unwrap();
}

#[test]
fn result_missing_one_data_file_is_rejected() {
    let manifest = two_data_manifest();
    let result = repaired(vec![output("track01.flac", 7)]);
    assert_rejected_502(&manifest, &result, "track02.flac has no output");
}

#[test]
fn repeated_single_file_does_not_stand_in_for_the_missing_one() {
    let manifest = two_data_manifest();
    let result = repaired(vec![output("track01.flac", 7), output("track01.flac", 7)]);
    assert_rejected_502(&manifest, &result, "duplicate track01.flac");
}

#[test]
fn parity_file_listed_as_an_output_is_rejected() {
    let manifest = two_data_manifest();
    let result = repaired(vec![
        output("track01.flac", 7),
        output("track02.flac", 9),
        output("set.par2", 8),
    ]);
    assert_rejected_502(&manifest, &result, "par2 file is not a Data output");
}

#[test]
fn output_with_noncanonical_key_is_rejected() {
    let manifest = two_data_manifest();
    let forged = OutputFile {
        file_name: "track02.flac".to_string(),
        key: object_key_for_file_name("track01.flac"),
        size: 9,
    };
    let result = repaired(vec![output("track01.flac", 7), forged]);
    assert_rejected_502(&manifest, &result, "key is not canonical for its file name");
}

#[test]
fn zero_length_data_file_is_still_a_required_output() {
    let manifest = ScratchManifest {
        files: vec![
            data_file("track01.flac", 0),
            data_file("track02.flac", 9),
            ScratchFile {
                file_name: "set.par2".to_string(),
                key: object_key_for_file_name("set.par2"),
                size: 8,
                role: FileRole::Par2,
            },
        ],
        ..two_data_manifest()
    };
    let result = repaired(vec![output("track02.flac", 9)]);
    assert_rejected_502(&manifest, &result, "zero-length Data file omitted");
}

#[test]
fn recreated_zero_length_data_file_completes_the_set() {
    let manifest = ScratchManifest {
        files: vec![
            data_file("track01.flac", 0),
            data_file("track02.flac", 9),
            ScratchFile {
                file_name: "set.par2".to_string(),
                key: object_key_for_file_name("set.par2"),
                size: 8,
                role: FileRole::Par2,
            },
        ],
        ..two_data_manifest()
    };
    let result = repaired(vec![output("track01.flac", 123), output("track02.flac", 9)]);
    validate_repaired_output_set(&manifest, &result).unwrap();
}

#[test]
fn unrepairable_result_keeps_its_unchanged_semantics() {
    let manifest = two_data_manifest();
    let result = RepairResult {
        status: RepairStatus::Unrepairable,
        exit_code: Some(1),
        files: vec![],
        manifest_digest: String::new(),
    };
    validate_repaired_output_set(&manifest, &result).unwrap();
}
