use super::*;

const REC: &str = "11111111-1111-4111-8111-111111111111";

fn recording() -> Target {
    Target {
        kind: TargetKind::Recording,
        mbid: REC.into(),
    }
}

fn job(request_id: &str, state: State) -> FulfilmentJob {
    FulfilmentJob {
        request_id: request_id.into(),
        target: recording(),
        origin: Origin::Human,
        priority: Origin::Human.priority(),
        state,
        attempts: 0,
        due_at: 0,
        created_at: 0,
        updated_at: 0,
        version: 0,
        last_error: None,
    }
}

#[test]
fn settings_default_to_dormant_super_admin_only() {
    let settings = FulfilmentSettings::default();
    assert!(!settings.enabled && !settings.paid_member_requests && !settings.fetch_full_album);
    assert_eq!(settings.max_simultaneous, 1);
    assert_eq!(settings.validate(), Ok(()));
    let zero = FulfilmentSettings {
        max_simultaneous: 0,
        ..settings
    };
    assert_eq!(zero.validate(), Err("max_simultaneous"));
    let json = serde_json::to_value(FulfilmentSettings::default()).unwrap();
    assert_eq!(json["enabled"], false);
    assert_eq!(json["paid_member_requests"], false);
}

#[test]
fn only_reserved_or_started_jobs_hold_a_source_slot() {
    let fetching = |slot_reserved, source_job_id: Option<&str>| State::Fetching {
        scope: FetchScope::Track,
        chosen: Chosen {
            candidate: Candidate::default(),
            release_mbid: None,
            recording_mbid: None,
        },
        slot_reserved,
        source_job_id: source_job_id.map(Into::into),
    };
    assert!(!fetching(false, None).holds_source_slot());
    assert!(fetching(true, None).holds_source_slot());
    assert!(fetching(true, Some("sj")).holds_source_slot());
    assert_eq!(fetching(true, Some("sj")).source_job_id(), Some("sj"));
    assert!(!State::Queued.holds_source_slot() && State::Queued.is_workable());
    assert!(!State::Playable.is_workable());
}

#[test]
fn stored_state_round_trips_as_json_and_defaults_to_human() {
    let chosen = Chosen {
        candidate: Candidate {
            source_id: "t1".into(),
            ..Candidate::default()
        },
        release_mbid: None,
        recording_mbid: Some(REC.into()),
    };
    let state = State::Fetching {
        scope: FetchScope::Track,
        chosen,
        slot_reserved: false,
        source_job_id: None,
    };
    let job = job("r1", state);
    let json = serde_json::to_string(&job).unwrap();
    assert!(json.contains("\"state\":\"fetching\"") && json.contains("\"origin\":\"human\""));
    assert_eq!(serde_json::from_str::<FulfilmentJob>(&json).unwrap(), job);

    let legacy = json
        .replace("\"origin\":\"human\",", "")
        .replace("\"priority\":100,", "");
    let parsed: FulfilmentJob = serde_json::from_str(&legacy).unwrap();
    assert_eq!((parsed.origin, parsed.priority), (Origin::Human, 100));
}
