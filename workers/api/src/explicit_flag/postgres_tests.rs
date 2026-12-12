use super::*;
use crate::listen_history::postgres_tests::connect;
use nntune_music_source::transport::{HttpResponse, TransportError};
use std::cell::RefCell;

const NOW: i64 = 4_000_000_000;

fn id(kind: u8, n: u8) -> String {
    format!("ee{kind:02x}0000-0000-4000-8000-0000000000{n:02x}")
}

/// Answers each Deezer request by its ISRC and records the ISRCs it was asked about.
struct Deezer {
    replies: Vec<(&'static str, &'static str)>,
    asked: RefCell<Vec<String>>,
}

impl HttpTransport for Deezer {
    async fn send(&self, request: HttpRequest, _: u32) -> Result<HttpResponse, TransportError> {
        let isrc = request.url.rsplit(':').next().unwrap().to_owned();
        let (_, reply) = *self
            .replies
            .iter()
            .find(|(asked, _)| *asked == isrc)
            .unwrap_or_else(|| panic!("unexpected Deezer lookup for {isrc}"));
        self.asked.borrow_mut().push(isrc);
        Ok(HttpResponse {
            status: 200,
            headers: Vec::new(),
            body: reply.as_bytes().to_vec(),
        })
    }
    async fn sleep_ms(&self, _: u32) {}
}

#[tokio::test]
async fn the_real_tables_give_titles_then_deezer_then_the_stored_answer() {
    let mut client = connect().await;
    let tx = client.transaction().await.unwrap();
    let (titled, clean, from_release, asked, no_data, stored, nothing) = (
        id(1, 1),
        id(1, 2),
        id(1, 3),
        id(1, 4),
        id(1, 5),
        id(1, 6),
        id(1, 7),
    );
    for (n, release, recording, isrc) in [
        (1, "Album", "Song (Explicit)", Some("GBAAA2600001")),
        (2, "Album", "Song [Clean]", None),
        (3, "Album (Explicit)", "Song", None),
        (4, "Album", "Song", Some("GBAAA2600004")),
        (5, "Album", "Song", Some("GBAAA2600005")),
        (6, "Album", "Song", None),
        (7, "Album", "Song", None),
    ] {
        tx.execute(
            "INSERT INTO public.mb_release (mbid, title) VALUES ($1::text::uuid, $2)",
            &[&id(2, n), &release],
        )
        .await
        .unwrap();
        tx.execute(
            "INSERT INTO public.mb_recording (mbid, release_mbid, title, duration_ms)
             VALUES ($1::text::uuid, $2::text::uuid, $3, 1000)",
            &[&id(1, n), &id(2, n), &recording],
        )
        .await
        .unwrap();
        if let Some(isrc) = isrc {
            tx.execute(
                "INSERT INTO public.mb_recording_isrc (recording_mbid, isrc) VALUES ($1::text::uuid, $2)",
                &[&id(1, n), &isrc],
            )
            .await
            .unwrap();
        }
    }
    // An earlier lookup already answered one song: it is kept and never asked again.
    tx.execute(
        "INSERT INTO public.recording_explicit (recording_mbid, explicit, checked_at) VALUES ($1::text::uuid, FALSE, 1)",
        &[&stored],
    )
    .await
    .unwrap();
    let all = [
        &titled,
        &clean,
        &from_release,
        &asked,
        &no_data,
        &stored,
        &nothing,
    ]
    .map(String::as_str);

    take_misses();
    let before = read(&tx, &all, NOW).await.unwrap();
    assert_eq!(
        before.len(),
        1,
        "only the stored answer is known: {before:?}"
    );
    assert_eq!(before[&stored], Some(false));
    let missed = take_misses();
    assert_eq!(
        missed.len(),
        FILL_CAP,
        "a response notes at most {FILL_CAP} to fill"
    );
    assert!(!missed.contains(&stored));

    let deezer = Deezer {
        replies: vec![
            ("GBAAA2600004", r#"{"explicit_lyrics":true}"#),
            ("GBAAA2600005", r#"{"error":{"code":800}}"#),
        ],
        asked: RefCell::new(Vec::new()),
    };
    let to_fill: Vec<String> = all.iter().map(|m| (*m).to_owned()).collect();
    let (claimed, answered) = fill(&tx, &tx, &deezer, &to_fill, NOW).await.unwrap();
    // The stored answer is not claimed; the title marks need no Deezer call.
    assert_eq!((claimed, answered), (6, 4));
    let mut asked_isrcs = deezer.asked.borrow().clone();
    asked_isrcs.sort();
    assert_eq!(asked_isrcs, ["GBAAA2600004", "GBAAA2600005"]);

    let after = read(&tx, &all, NOW).await.unwrap();
    assert_eq!(after[&titled], Some(true));
    assert_eq!(after[&clean], Some(false));
    assert_eq!(
        after[&from_release],
        Some(true),
        "the release title counts when the recording's says nothing"
    );
    assert_eq!(after[&asked], Some(true));
    assert_eq!(
        after[&no_data], None,
        "Deezer had no answer: known to be unknown"
    );
    assert_eq!(after[&stored], Some(false));
    assert_eq!(
        after[&nothing], None,
        "no title mark and no ISRC: claimed, never answered"
    );
    assert!(take_misses().is_empty(), "nothing fresh is asked for again");

    // After the wait, only the lookups that got no answer are asked again.
    let later = NOW + NO_ANSWER_TTL_SECS + 1;
    let again = Deezer {
        replies: vec![("GBAAA2600005", r#"{"explicit_lyrics":false}"#)],
        asked: RefCell::new(Vec::new()),
    };
    read(&tx, &all, later).await.unwrap();
    assert_eq!(
        take_misses().len(),
        2,
        "the two unanswered songs, no others"
    );
    let (claimed, answered) = fill(&tx, &tx, &again, &to_fill, later).await.unwrap();
    assert_eq!((claimed, answered), (2, 1));
    assert_eq!(*again.asked.borrow(), ["GBAAA2600005"]);
    let last = read(&tx, &all, later).await.unwrap();
    assert_eq!(last[&no_data], Some(false));
    assert_eq!(last[&asked], Some(true), "an answer is kept");
    tx.rollback().await.unwrap();
}

/// One artist, one album, three songs: song 1 marked, song 2 known clean, song 3 unanswered.
async fn seed_album(tx: &tokio_postgres::Transaction<'_>) -> (String, String, String) {
    let (artist, group, release) = (id(3, 1), id(4, 1), id(2, 1));
    tx.execute(
        "INSERT INTO public.mb_artist (mbid, name, sort_name) VALUES ($1::text::uuid, 'Artist', 'Artist')",
        &[&artist],
    )
    .await
    .unwrap();
    tx.execute(
        "INSERT INTO public.mb_release_group (mbid, name, artist_mbid, type)
         VALUES ($1::text::uuid, 'Album', $2::text::uuid, 'Album')",
        &[&group, &artist],
    )
    .await
    .unwrap();
    tx.execute(
        "INSERT INTO public.mb_release (mbid, artist_mbid, title, release_group_mbid, release_type, year)
         VALUES ($1::text::uuid, $2::text::uuid, 'Album', $3::text::uuid, 'Album', 2001)",
        &[&release, &artist, &group],
    )
    .await
    .unwrap();
    for n in 1..=3u8 {
        tx.execute(
            "INSERT INTO public.mb_recording (mbid, release_mbid, title, duration_ms)
             VALUES ($1::text::uuid, $2::text::uuid, $3, 1000)",
            &[&id(1, n), &release, &format!("Song {n}")],
        )
        .await
        .unwrap();
        tx.execute(
            "INSERT INTO public.mb_track (release_mbid, recording_mbid, medium_no, track_no)
             VALUES ($1::text::uuid, $2::text::uuid, 1, $3)",
            &[&release, &id(1, n), &i16::from(n)],
        )
        .await
        .unwrap();
    }
    for (n, explicit) in [(1u8, true), (2, false)] {
        tx.execute(
            "INSERT INTO public.recording_explicit (recording_mbid, explicit, checked_at) VALUES ($1::text::uuid, $2, 1)",
            &[&id(1, n), &explicit],
        )
        .await
        .unwrap();
    }
    (artist, group, release)
}

#[tokio::test]
async fn artist_and_album_pages_carry_the_stored_mark_and_leave_the_unknown_unmarked() {
    use crate::catalogue_detail::{self, Kind};
    let mut client = connect().await;
    let tx = client.transaction().await.unwrap();
    let (artist, group, _) = seed_album(&tx).await;
    let marks = |tracks: &serde_json::Value| -> Vec<(String, Option<bool>)> {
        tracks
            .as_array()
            .unwrap()
            .iter()
            .map(|t| {
                (
                    t["mbid"].as_str().unwrap().to_owned(),
                    t["explicit"].as_bool(),
                )
            })
            .collect()
    };
    let want = [
        (id(1, 1), Some(true)),
        (id(1, 2), Some(false)),
        (id(1, 3), None),
    ];
    for (kind, id_of, tracks_key) in [
        (Kind::Artist, artist.as_str(), "top_tracks"),
        (Kind::ReleaseGroup, group.as_str(), "tracks"),
    ] {
        let mut page = catalogue_detail::read(&tx, kind, id_of, None)
            .await
            .unwrap()
            .unwrap_or_else(|| panic!("no {tracks_key} page"));
        let available = Default::default();
        let shown = page.credit_targets(&available);
        let shown: Vec<&str> = shown.iter().map(String::as_str).collect();
        page.mark_explicit(&read(&tx, &shown, NOW).await.unwrap());
        let titles = catalogue_detail::titles(&tx, &page.untitled(&available))
            .await
            .unwrap();
        let body = page.render(
            &available,
            &titles,
            false,
            &Default::default(),
            &Default::default(),
        );
        let mut got = marks(&body[tracks_key]);
        got.sort();
        assert_eq!(got, want, "{tracks_key}: {body}");
    }
    tx.rollback().await.unwrap();
}

const WANT: [(u8, Option<bool>); 3] = [(1, Some(true)), (2, Some(false)), (3, None)];

fn want(got: Vec<(String, Option<bool>)>) {
    let mut got = got;
    got.sort();
    let want: Vec<_> = WANT.iter().map(|(n, mark)| (id(1, *n), *mark)).collect();
    assert_eq!(got, want);
}

#[tokio::test]
async fn radio_items_carry_the_stored_mark() {
    use crate::radio::{self, Kind, Seed};
    let mut client = connect().await;
    let tx = client.transaction().await.unwrap();
    let (_, group, _) = seed_album(&tx).await;
    let songs: Vec<String> = (1..=3).map(|n| id(1, n)).collect();
    let seeds = [Seed {
        kind: Kind::Album,
        mbid: group,
    }];
    let pool = crate::radio_mirror::read(&tx, &seeds, &songs)
        .await
        .unwrap()
        .expect("the album seed resolves");
    let (pool, _) = radio::merge(Vec::new(), pool, &songs);
    let query =
        radio::parse_radio_query(&format!("seed=album:{}&limit=10", seeds[0].mbid)).unwrap();
    let shortlist = radio::shortlist(&query, &pool);
    let playable: crate::catalogue::Playable = songs.iter().map(|s| (s.clone(), None)).collect();
    let mut items = radio::items(&shortlist, &playable, query.limit);
    let shown: Vec<&str> = items.iter().map(|t| t.mbid.as_str()).collect();
    let flags = read(&tx, &shown, NOW).await.unwrap();
    items
        .iter_mut()
        .for_each(|t| t.explicit = mark(&flags, &t.mbid));
    want(items.iter().map(|t| (t.mbid.clone(), t.explicit)).collect());
    tx.rollback().await.unwrap();
}

#[tokio::test]
async fn lyrics_hits_carry_the_stored_mark() {
    let mut client = connect().await;
    let tx = client.transaction().await.unwrap();
    seed_album(&tx).await;
    // The lyrics lookup reads the search view, which a fresh database leaves unpopulated.
    tx.batch_execute("REFRESH MATERIALIZED VIEW public.mb_search_track")
        .await
        .unwrap();
    for n in 1..=3u8 {
        tx.execute(
            "INSERT INTO public.track_lyrics_index (track_id, lrclib_id, body)
             VALUES ($1::text::uuid, $2, 'a long and winding road')",
            &[&id(1, n), &i64::from(n)],
        )
        .await
        .unwrap();
    }
    let query = crate::lyrics_search::parse_lyrics_query("q=winding+road+long&limit=10").unwrap();
    let found = crate::lyrics_search::matches(&tx, &query, None)
        .await
        .unwrap();
    let mut hits = crate::lyrics_search::with_tracks(&tx, found).await.unwrap();
    let shown: Vec<&str> = hits.iter().map(|h| h.track.mbid.as_str()).collect();
    let flags = read(&tx, &shown, NOW).await.unwrap();
    hits.iter_mut()
        .for_each(|h| h.track.explicit = mark(&flags, &h.track.mbid));
    want(
        hits.iter()
            .map(|h| (h.track.mbid.clone(), h.track.explicit))
            .collect(),
    );
    tx.rollback().await.unwrap();
}

#[tokio::test]
async fn playlist_recommendations_carry_the_stored_mark() {
    use crate::catalogue_detail::{self, Kind};
    let mut client = connect().await;
    let tx = client.transaction().await.unwrap();
    let (artist, _, _) = seed_album(&tx).await;
    let artists = catalogue_detail::playlist_artists(&tx, &[id(1, 1)])
        .await
        .unwrap();
    assert_eq!(artists, [artist]);
    let Some(catalogue_detail::Page::Artist(page)) =
        catalogue_detail::read(&tx, Kind::Artist, &artists[0], None)
            .await
            .unwrap()
    else {
        panic!("no artist page");
    };
    let mut fresh: Vec<_> = page.candidates.into_iter().collect();
    let shown: Vec<&str> = fresh.iter().map(|t| t.mbid.as_str()).collect();
    let flags = read(&tx, &shown, NOW).await.unwrap();
    fresh
        .iter_mut()
        .for_each(|t| t.explicit = mark(&flags, &t.mbid));
    want(fresh.iter().map(|t| (t.mbid.clone(), t.explicit)).collect());
    tx.rollback().await.unwrap();
}
