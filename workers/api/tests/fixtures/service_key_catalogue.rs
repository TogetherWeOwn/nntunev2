use crate::catalogue::{TrackDbRow, TrackPage};
use crate::private_library::ServiceTrackQuery;
use std::cell::Cell;

#[derive(Default)]
struct ServiceCatalogueFixture {
    credential: RefCell<Option<String>>,
    rows: RefCell<Vec<TrackDbRow>>,
    unavailable: Cell<bool>,
}

impl ServiceCatalogueFixture {
    fn fetch(
        &self,
        user: &str,
        credential: &str,
        query: ServiceTrackQuery<'_>,
    ) -> Result<Option<TrackPage>, StoreError> {
        let configured = self.credential.borrow();
        let Some(expected) = configured.as_ref() else {
            return Ok(None);
        };
        assert_eq!(user, "user-plays-1");
        assert_eq!(credential, expected);
        if self.unavailable.get() {
            return Err(StoreError);
        }
        let rows: Vec<_> = self
            .rows
            .borrow()
            .iter()
            .filter(|row| {
                query
                    .recordings
                    .is_none_or(|mbids| mbids.contains(&row.recording_mbid.as_str()))
            })
            .cloned()
            .collect();
        let limit = query.limit.unwrap_or(rows.len());
        Ok(Some(
            crate::catalogue::page_tracks(rows, query.cursor, limit).unwrap(),
        ))
    }
}

#[test]
fn service_key_catalogue_routes_preserve_the_bare_array_and_page_by_recording() {
    let (mut h, _, secret) = play_bearer_harness("library:read", false);
    h.config = h.config.with_headless_playback(true);
    h.config.private_listening = crate::private_listening::PrivateListening::parse(
        r#"{"owner_user_id":"user-plays-1","invite_ids":[1],"expires_at":1800000000}"#,
    );
    assert!(h.config.private_listening.is_some());
    seed_catalogue(&h);
    seed_library(&h, "user-plays-1");
    let credential = block_on(h.store.native_credentials_for_user("user-plays-1")).unwrap()[0]
        .record
        .id
        .clone();
    let call = |path: &str| {
        let req = Request {
            method: "GET".into(),
            path: path.into(),
            cookie: None,
            origin: None,
            authorization: Some(format!("Bearer {secret}")),
            stripe_signature: None,
            body: Vec::new(),
        };
        block_on(handle(&h.ctx(), &req))
    };
    let json = |path: &str| {
        let response = call(path);
        assert_eq!(response.status, 200, "{path}: {}", response.body);
        serde_json::from_str::<serde_json::Value>(&response.body).unwrap()
    };
    let member_track = format!("/v1/tracks/{CAT_REC_A}");
    assert_eq!(json("/v1/tracks")[0]["mbid"], CAT_REC_A);
    assert_eq!(json(&member_track)["mbid"], CAT_REC_A);

    h.store
        .service_catalogue
        .credential
        .replace(Some(credential));
    let sample = h.store.catalogue_tracks.borrow()[0].clone();
    let rows = (1..=51)
        .map(|position| TrackDbRow {
            recording_mbid: format!("10000000-0000-4000-8000-{position:012x}"),
            track_no: Some(position),
            ..sample.clone()
        })
        .collect();
    h.store.service_catalogue.rows.replace(rows);
    let bare = json("/v1/tracks");
    assert_eq!(bare.as_array().unwrap().len(), 51);
    let bot_page = json("/v1/tracks?limit=100");
    assert_eq!(bot_page["items"], bare);
    assert!(bot_page["next_cursor"].is_null());
    let page = json("/v1/tracks?limit=50");
    assert_eq!(page["items"].as_array().unwrap().len(), 50);
    let cursor = page["next_cursor"].as_str().unwrap();
    let last = json(&format!("/v1/tracks?cursor={cursor}"));
    assert_eq!(last["items"], serde_json::json!([bare[50]]));
    assert!(last["next_cursor"].is_null());
    let service_track = format!("/v1/tracks/{}", bare[0]["mbid"].as_str().unwrap());
    assert_eq!(json(&service_track), bare[0]);
    assert_eq!(json(&member_track)["available"], false);
    // Only the one-track read looks credits up; it adds to the release artist.
    assert_eq!(json(&service_track)["artist_credit"], "Fixture Artist");
    let credit = crate::catalogue_credit::Credit {
        artists: vec![crate::catalogue_credit::CreditedArtist {
            mbid: "ffffffff-1111-2222-3333-444444444444".into(),
            name: "Fixture Artist".into(),
            join_phrase: " & ".into(),
        }],
        artist_credit: Some("Fixture Artist & Guest".into()),
    };
    h.store.mirror_credit.replace(Some(credit));
    let credited = json(&service_track);
    assert_eq!(credited["artist_credit"], "Fixture Artist & Guest");
    assert_eq!(credited["artists"][0]["join_phrase"], " & ");
    assert_eq!(credited["artist"], "Fixture Artist");
    assert_eq!(json("/v1/tracks")[0], bare[0]);
    assert_eq!(call("/v1/tracks?cursor=").status, 422);

    h.store.service_catalogue.unavailable.set(true);
    assert_eq!(call("/v1/tracks").status, 503);
    assert_eq!(call(&service_track).status, 503);
}
