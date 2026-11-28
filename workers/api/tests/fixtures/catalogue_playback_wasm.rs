use std::time::{Duration, SystemTime, UNIX_EPOCH};

use nntune_core::s3_locator::S3Binding;
use wasm_bindgen::{prelude::*, JsCast};
use worker::web_sys;

use crate::{
    postgres::PgClient,
    private_catalogue_read::{lookup_scoped, PublicationScope},
    private_listening::PrivateListening,
    private_playback::{
        browser::{BrowserScope, BrowserStart},
        PrivatePlayback,
    },
    session::{issue_session, verify_session_dual, SessionKeys},
    storage_digest_read::custody::PlaybackRoot,
    worker_entry::private_browser_custody::project,
};

#[path = "../../../ingest/tests/fixtures/catalogue_postgres_wasm.rs"]
mod postgres;

// This is deployment scope, supplied independently of the upload receipt.
fn id(value: u8) -> [u8; 16] {
    let mut bytes = [value; 16];
    bytes[6] = 0x40;
    bytes[8] = 0x80;
    bytes
}

fn now() -> SystemTime {
    UNIX_EPOCH + Duration::from_millis(worker::Date::now().as_millis())
}

#[wasm_bindgen]
pub async fn catalogue_playback_timer_cancellation() {
    crate::worker_entry::with_deadline(async { Ok(()) }, 5, ())
        .await
        .unwrap();
    worker::Delay::from(Duration::from_millis(20)).await;
}

#[wasm_bindgen]
pub async fn resolve_uploaded_playback(track: String, grant_key: String) -> String {
    let db = postgres::connect().await;
    let scope = BrowserScope {
        publication: PublicationScope {
            environment: id(1),
            library: id(2),
            provider_configuration: id(7),
            bucket: "fixture-bucket",
        },
        root_version: id(0),
    };
    let accepted_seq: i64 = db
        .query_one(
            "SELECT accepted_seq FROM public.ingest_jobs WHERE id = 'catalogue-old'",
            &[],
        )
        .await
        .unwrap()
        .get(0);
    let time = now().duration_since(UNIX_EPOCH).unwrap().as_secs();
    let deadline = UNIX_EPOCH + Duration::from_secs(time + 120);
    assert!(db
        .query_one(
            include_str!("private_catalogue_attach.sql"),
            &[&track, &deadline]
        )
        .await
        .unwrap()
        .get::<_, bool>(0));
    const MEMBER: &str = "catalogue-other";
    let keys = SessionKeys::single(&[24; 32]);
    let cookie = issue_session(keys.primary, MEMBER, time, 120).unwrap();
    let claims = verify_session_dual(&keys, &cookie, time).unwrap();
    let invite: i64 = db
        .query_one(
            include_str!("private_playback_session.sql"),
            &[
                &claims.session_id,
                &MEMBER,
                &(claims.created_at as i64),
                &(claims.expires_at as i64),
            ],
        )
        .await
        .unwrap()
        .get(0);
    let policy = PrivateListening::parse(&serde_json::json!({
        "owner_user_id": "catalogue-owner", "invite_ids": [invite], "expires_at": claims.expires_at
    }).to_string()).unwrap();

    let mut db = PgClient::new(db);
    let (published, row) = lookup_scoped(&db, &track, scope.publication, None, None)
        .await
        .unwrap()
        .expect("committed catalogue source");
    assert_eq!(row.get::<_, i64>("accepted_seq"), accepted_seq);
    let S3Binding::VersionId(version) = published.locator.binding() else {
        panic!("catalogue lookup must return a version");
    };
    let start = BrowserStart {
        track_id: track,
        session_id: "catalogue-tab".into(),
        play_id: None,
        request_id: None,
    };
    let service = PrivatePlayback {
        policy: Some(&policy),
        grant_secret: grant_key.as_bytes(),
    };
    let receipt = service
        .open_browser(&mut db, &claims, &start, scope, now)
        .await
        .unwrap()
        .expect("issued private playback receipt");
    let relay = receipt.relay();
    assert_eq!(relay.duration_ms.get(), 14_000);
    let bearer = &relay.grant.token;
    let loaded = service
        .load_for_stream(&db, bearer, scope, now, false)
        .await
        .unwrap()
        .expect("committed browser receipt");
    let playback = service
        .resolve(
            &mut db,
            &loaded,
            bearer,
            &PlaybackRoot {
                version: scope.root_version,
                secret: &[17; 32],
            },
            now,
        )
        .await
        .unwrap()
        .expect("protected private playback");
    assert!(
        playback.media.locator() == &published.locator,
        "resolved locator must match the committed catalogue locator"
    );
    let snapshot = project(&loaded, playback, bearer).unwrap();
    assert_eq!(&snapshot.media_version, version);
    serde_json::json!({
        "bearer": bearer,
        "play": relay.lease.play_id,
        "snapshot": snapshot,
    })
    .to_string()
}

#[wasm_bindgen]
pub async fn seed_subsonic_playback(track: String, key: String) -> String {
    use crate::private_library::{stage_admission, Admission};

    const MEMBER: &str = "catalogue-other";
    const ISSUER: &str = "catalogue-owner";
    let mut db = postgres::connect().await;
    if db
        .query_one(
            "SELECT to_regclass('public.private_library_admissions') IS NULL",
            &[],
        )
        .await
        .unwrap()
        .get::<_, bool>(0)
    {
        db.batch_execute(include_str!("../../src/private_library_schema.sql"))
            .await
            .unwrap();
    }
    let row = db.query_one(
        "SELECT i.id FROM public.invite_codes i JOIN public.users u ON i.code_hash = u.invite_code_hash
         WHERE u.id = $1 AND i.redeemed_by = u.id",
        &[&MEMBER],
    ).await.unwrap();
    let invite: i64 = row.get(0);
    let row = db.query_one(
        "SELECT s.source_job_id, w.plaintext_sha256 FROM public.catalogue_s3_sources s
         JOIN public.storage_validated_digest_winners w USING (object_id) WHERE s.track_id = $1::text::uuid",
        &[&track],
    ).await.unwrap();
    let digest: [u8; 32] = row.get::<_, &[u8]>(1).try_into().unwrap();
    let raw = serde_json::json!({
        "owner_user_id": ISSUER, "invite_ids": [invite],
        "expires_at": now().duration_since(UNIX_EPOCH).unwrap().as_secs() + 120,
        "library_scope": {
            "environment_id": "01010101-0101-4001-8001-010101010101",
            "library_id": "02020202-0202-4002-8002-020202020202",
        }
    })
    .to_string();
    let policy = PrivateListening::parse(&raw).unwrap();
    let tx = db.transaction().await.unwrap();
    assert!(stage_admission(
        &tx,
        Some(&policy),
        Admission {
            issuer: ISSUER,
            recipient: MEMBER,
            invite_id: invite,
            track_id: &track,
            job_id: row.get(0),
            plaintext_sha256: &digest,
        }
    )
    .await
    .unwrap());
    tx.execute(
        "INSERT INTO public.subsonic_credentials (user_id, subsonic_username, api_key_hmac, pepper_version)
         VALUES ($1, 'catalogue-fixture-subsonic', $2, 1)",
        &[&MEMBER, &crate::native_rest::credential_hmac(&key, &[44; 32])],
    ).await.unwrap();
    // The browser portion of the fixture has finished with this account.
    tx.execute(
        "DELETE FROM public.playback_leases WHERE user_id = $1",
        &[&MEMBER],
    )
    .await
    .unwrap();
    tx.commit().await.unwrap();
    raw
}

#[wasm_bindgen]
pub async fn subsonic_playback_fetch(
    request: web_sys::Request,
    env: JsValue,
) -> Result<web_sys::Response, JsValue> {
    crate::subsonic_response(&mut request.into(), env.unchecked_into())
        .await
        .map(Into::into)
        .map_err(|_| JsValue::from_str("synthetic Subsonic dispatch failed"))
}
