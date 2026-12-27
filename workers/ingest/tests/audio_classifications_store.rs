use nntune_ingest::{
    audio_classifications::{classify_entries, ClassificationCheckpoint, MirrorEvidence},
    audio_grouping::prepare_manifest,
    audio_manifest::{AcceptedAudioManifest, AudioHints},
    audio_selection::{AudioSelectionPlan, ExtractedAudio},
    dispatch::content_sha256_hex,
};

const JOB: &str = "class_job";
const OWNER: &str = "owner";
const RECORDING: &str = "aaaaaaaa-1111-4111-8111-111111111111";
const RELEASE: &str = "cccccccc-3333-4333-8333-333333333333";
const SNAPSHOT: &str = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";

fn manifest() -> AcceptedAudioManifest {
    let xml = "<nzb xmlns=\"http://www.newzbin.com/DTD/2003/nzb\"><file poster=\"test\" date=\"0\" subject=\"&quot;0.flac&quot; yEnc (1/1)\"><groups><group>alt.binaries.test</group></groups><segments><segment bytes=\"100\" number=\"1\">part0@example.invalid</segment></segments></file></nzb>";
    let plan = AudioSelectionPlan::from_original(xml, &content_sha256_hex(xml.as_bytes()))
        .expect("test fixture");
    let extracted = plan
        .selections()
        .iter()
        .map(|s| ExtractedAudio {
            audio_ordinal: s.audio_ordinal(),
            selector: s.selector().clone(),
            hints: AudioHints {
                album: Some("Album".into()),
                track_artist: Some("Artist".into()),
                title: Some("A".into()),
                track_no: Some(1),
                ..AudioHints::default()
            },
        })
        .collect();
    prepare_manifest(JOB, OWNER, &plan, extracted).expect("test fixture")
}

fn checkpoints() -> Vec<ClassificationCheckpoint> {
    let frozen = manifest();
    let verified = Some(MirrorEvidence {
        recording_mbid: RECORDING.into(),
        release_mbid: RELEASE.into(),
        snapshot_sha256: SNAPSHOT.into(),
        medium_no: 1,
        track_no: 1,
    });
    vec![
        classify_entries(&frozen, &[None]).expect("test fixture"),
        classify_entries(&frozen, &[verified]).expect("test fixture"),
    ]
}

#[test]
fn checkpoints_round_trip_through_json_exactly() {
    for checkpoint in checkpoints() {
        let raw = serde_json::to_string(&checkpoint).unwrap();
        let parsed = ClassificationCheckpoint::parse(&raw).unwrap();
        assert!(parsed == checkpoint);
        assert_eq!(serde_json::to_string(&parsed).unwrap(), raw);
        assert_eq!(parsed.entries(), checkpoint.entries());
    }
}

#[test]
fn binding_refuses_wrong_job_or_owner() {
    let checkpoint = &checkpoints()[0];
    assert!(checkpoint.is_for(JOB, OWNER));
    assert!(!checkpoint.is_for("other_job", OWNER));
    assert!(!checkpoint.is_for(JOB, "other-owner"));
    assert!(!checkpoint.is_for(OWNER, JOB));
    assert!(!checkpoint.is_for("", ""));
}

#[test]
fn invalid_json_is_refused_on_parse() {
    use nntune_ingest::audio_classifications::ClassError;

    let checkpoint = &checkpoints()[0];
    let valid = serde_json::to_string(checkpoint).unwrap();
    assert_eq!(
        ClassificationCheckpoint::parse(&valid),
        Ok(checkpoint.clone())
    );
    let mut value: serde_json::Value = serde_json::from_str(&valid).unwrap();
    value["unexpected"] = serde_json::json!(true);
    let mut missing: serde_json::Value = serde_json::from_str(&valid).unwrap();
    missing.as_object_mut().unwrap().remove("entries");
    for raw in [
        &valid[..valid.len() - 1],
        "",
        "not json",
        "[]",
        "null",
        "\"text\"",
        "{}",
        &value.to_string(),
        &missing.to_string(),
    ] {
        assert_eq!(
            ClassificationCheckpoint::parse(raw),
            Err(ClassError::Evidence),
            "{raw}"
        );
    }
}
