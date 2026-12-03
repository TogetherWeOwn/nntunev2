//! The feed History on the CI step's own template copy of the migrated
//! `nntune_ci`, which holds the app and mirror schemas side by side.

use nntune_popular_feed::plan::{Candidate, History, Skip};
use nntune_popular_feed::Entry;
use tokio_postgres::{config::Host, Client, Config, NoTls};

use super::PgHistory;

const CATALOGUED: &str = "aaaaaaaa-0000-4000-8000-000000000001";
const QUEUED_JOB: &str = "aaaaaaaa-0000-4000-8000-000000000002";
const OPEN_REQUEST: &str = "aaaaaaaa-0000-4000-8000-000000000003";
const FAILED_JOB: &str = "aaaaaaaa-0000-4000-8000-000000000004";
const DECLINED: &str = "aaaaaaaa-0000-4000-8000-000000000005";
const OWNED_ONLY: &str = "aaaaaaaa-0000-4000-8000-000000000006";
const NEW: &str = "aaaaaaaa-0000-4000-8000-000000000007";
const ISRC_QUEUED: &str = "GBAAA2600001";
const ISRC_NEW: &str = "GBAAA2600002";

async fn connect() -> Client {
    let url = std::env::var("NNTUNE_TEST_DATABASE_URL").expect("the disposable Actions database");
    let mut config: Config = url.parse().unwrap();
    // The track-requests CI step's URL (numeric loopback); own template copy.
    assert_eq!(config.get_dbname(), Some("nntune_track_requests_ci"));
    config.dbname("nntune_feed_history_ci");
    assert!(config.get_hostaddrs().is_empty());
    assert!(matches!(config.get_hosts(), [Host::Tcp(host)]
        if matches!(host.as_str(), "127.0.0.1" | "::1")));
    let (client, connection) = config.connect(NoTls).await.unwrap();
    tokio::spawn(async move { connection.await.unwrap() });
    client
}

/// The job columns the History reads; generated from the JSON.
fn job(id: &str, mbid: &str, state: &str) -> String {
    format!(
        r#"{{"request_id":"{id}","target":{{"kind":"recording","mbid":"{mbid}"}},
            "origin":"human","priority":10,"state":{{"state":"{state}"}},
            "due_at":1,"created_at":1,"version":0}}"#
    )
}

async fn seed(db: &Client) {
    let user = "feed-history-user";
    db.execute(
        "INSERT INTO users (id, email, created_at) VALUES ($1, 'feed-history@example.test', 1)",
        &[&user],
    )
    .await
    .unwrap();
    let ledger = "INSERT INTO library (idempotency_key, job_id, user_id, recording_mbids) \
                  VALUES ($1, $1, $2, $3)";
    // Upper case in the ledger still matches.
    let shared = vec![CATALOGUED.to_uppercase()];
    db.execute(ledger, &[&"shared", &None::<&str>, &shared])
        .await
        .unwrap();
    let owned = vec![OWNED_ONLY.to_owned()];
    db.execute(ledger, &[&"owned", &Some(user), &owned])
        .await
        .unwrap();
    // Catalogued wins over a job on the same recording.
    for (mbid, state) in [
        (QUEUED_JOB, "queued"),
        (FAILED_JOB, "failed"),
        (CATALOGUED, "fetching"),
    ] {
        let sql = "INSERT INTO fulfilment_jobs (request_id, job, holds_slot) \
                   VALUES ($1, $2::text::jsonb, false)";
        let id = format!("r-{mbid}-{state}");
        db.execute(sql, &[&id, &job(&id, mbid, state)])
            .await
            .unwrap();
    }
    for (mbid, status, resolved) in [
        (OPEN_REQUEST, "open", None),
        (DECLINED, "declined", Some(2i64)),
    ] {
        db.execute(
            "INSERT INTO track_requests (id, target_kind, target_mbid, title, status, \
             created_at, resolved_at) VALUES ($1, 'recording', $1, 't', $2, 1, $3)",
            &[&mbid, &status, &resolved],
        )
        .await
        .unwrap();
    }
    db.execute(
        "INSERT INTO mb_recording (mbid, title) VALUES ($1::text::uuid, 't'), ($2::text::uuid, 't')",
        &[&QUEUED_JOB, &NEW],
    )
    .await
    .unwrap();
    db.execute(
        "INSERT INTO mb_recording_isrc (recording_mbid, isrc) \
         VALUES ($1::text::uuid, $2), ($3::text::uuid, $4)",
        &[&QUEUED_JOB, &ISRC_QUEUED, &NEW, &ISRC_NEW],
    )
    .await
    .unwrap();
}

fn candidate(mbid: Option<&str>, isrc: Option<&str>) -> Candidate {
    Candidate {
        entry: Entry {
            position: 1,
            artist: "a".into(),
            title: "t".into(),
            isrc: isrc.map(str::to_owned),
            recording_mbid: mbid.map(str::to_owned),
            release_mbid: None,
            artist_mbids: Vec::new(),
            track_ref: None,
        },
        charts: 1,
    }
}

#[tokio::test]
async fn history_skips_catalogued_queued_and_rejected_recordings() {
    let app = connect().await;
    seed(&app).await;
    let history = PgHistory::new(app, connect().await);
    let by_mbid = [
        (CATALOGUED, Some(Skip::Catalogued)),
        (QUEUED_JOB, Some(Skip::Queued)),
        (OPEN_REQUEST, Some(Skip::Queued)),
        (FAILED_JOB, Some(Skip::Rejected)),
        (DECLINED, Some(Skip::Rejected)),
        // Only a member's own ledger row: the shared catalogue lacks it.
        (OWNED_ONLY, None),
        (NEW, None),
    ];
    for (mbid, want) in by_mbid {
        let got = history.check(&candidate(Some(mbid), None)).await.unwrap();
        assert_eq!(got, want, "{mbid}");
    }
    // Without a chart MBID the mirror's ISRC recordings are checked.
    let isrc = |i| candidate(None, Some(i));
    assert_eq!(
        history.check(&isrc(ISRC_QUEUED)).await.unwrap(),
        Some(Skip::Queued)
    );
    assert_eq!(history.check(&isrc(ISRC_NEW)).await.unwrap(), None);
    assert_eq!(history.check(&isrc("GBAAA2600009")).await.unwrap(), None);
    // A chart MBID wins over its ISRC; neither passes to matching.
    let both = candidate(Some(NEW), Some(ISRC_QUEUED));
    assert_eq!(history.check(&both).await.unwrap(), None);
    assert_eq!(history.check(&candidate(None, None)).await.unwrap(), None);
}
