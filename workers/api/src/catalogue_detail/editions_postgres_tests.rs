//! The album, alternative-release and artist reads against real SQL, on releases
//! MusicBrainz gives the same recordings: an edition is one release, and it plays
//! only a copy published under that release at that position.

use super::*;
use crate::listen_history::postgres_tests::connect;
use serde_json::Value;

const ARTIST: &str = "a0000000-0000-4000-8000-000000000001";
const STATIONS: &str = "91000000-0000-4000-8000-000000000001";
// One disc of five, two discs of two and three, and a pressing identical to the
// first whose MBID sorts last. All three list the same recordings in one year.
const ONE_DISC: &str = "11111111-0000-4000-8000-000000000001";
const TWO_DISCS: &str = "22222222-0000-4000-8000-000000000002";
const TWIN: &str = "ffffffff-0000-4000-8000-000000000003";
const LOUD: &str = "92000000-0000-4000-8000-000000000002";
// Explicit and clean, sharing recordings as MusicBrainz data often does.
const EXPLICIT: &str = "33333333-0000-4000-8000-000000000003";
const CLEAN: &str = "44444444-0000-4000-8000-000000000004";

fn song(n: u8) -> String {
    format!("c0000000-0000-4000-8000-0000000000{n:02}")
}

const FIXTURE: &str = "
CREATE TEMP TABLE mb_artist (mbid uuid PRIMARY KEY, name text NOT NULL, type text, country char(2));
CREATE TEMP TABLE mb_release_group (mbid uuid PRIMARY KEY, name text NOT NULL, artist_mbid uuid, \"type\" text);
CREATE TEMP TABLE mb_release (mbid uuid PRIMARY KEY, artist_mbid uuid, title text NOT NULL, release_type text,
  year smallint, release_group_mbid uuid);
CREATE TEMP TABLE mb_recording (mbid uuid PRIMARY KEY, release_mbid uuid, title text NOT NULL, duration_ms int);
CREATE TEMP TABLE mb_track (release_mbid uuid NOT NULL, recording_mbid uuid NOT NULL, medium_no smallint NOT NULL,
  track_no smallint NOT NULL, PRIMARY KEY (release_mbid, medium_no, track_no));
CREATE TEMP TABLE mb_release_info (release_mbid uuid PRIMARY KEY, country char(2), release_date date);
CREATE TEMP TABLE mb_release_group_info (release_group_mbid uuid PRIMARY KEY, first_release_date date, secondary_types smallint);
CREATE TEMP TABLE mb_release_barcode (release_mbid uuid PRIMARY KEY);
CREATE TEMP TABLE mb_release_label (release_mbid uuid, label_mbid uuid);
CREATE TEMP TABLE mb_recording_isrc (recording_mbid uuid);
CREATE TEMP TABLE mb_recording_display_title (recording_mbid uuid PRIMARY KEY, title text NOT NULL);
INSERT INTO mb_artist VALUES ('a0000000-0000-4000-8000-000000000001', 'Band', 'Group', 'GB');
INSERT INTO mb_release_group VALUES
  ('91000000-0000-4000-8000-000000000001', 'Stations', 'a0000000-0000-4000-8000-000000000001', 'Album'),
  ('92000000-0000-4000-8000-000000000002', 'Loud', 'a0000000-0000-4000-8000-000000000001', 'Album');
INSERT INTO mb_release VALUES
  ('11111111-0000-4000-8000-000000000001', 'a0000000-0000-4000-8000-000000000001', 'Stations', 'Album', 1979,
   '91000000-0000-4000-8000-000000000001'),
  ('22222222-0000-4000-8000-000000000002', 'a0000000-0000-4000-8000-000000000001', 'Stations', 'Album', 1979,
   '91000000-0000-4000-8000-000000000001'),
  ('ffffffff-0000-4000-8000-000000000003', 'a0000000-0000-4000-8000-000000000001', 'Stations', 'Album', 1979,
   '91000000-0000-4000-8000-000000000001'),
  ('33333333-0000-4000-8000-000000000003', 'a0000000-0000-4000-8000-000000000001', 'Loud', 'Album', 2001,
   '92000000-0000-4000-8000-000000000002'),
  ('44444444-0000-4000-8000-000000000004', 'a0000000-0000-4000-8000-000000000001', 'Loud (Clean)', 'Album', 2001,
   '92000000-0000-4000-8000-000000000002');
INSERT INTO mb_release_info VALUES ('11111111-0000-4000-8000-000000000001', 'GB'),
  ('22222222-0000-4000-8000-000000000002', 'GB'), ('ffffffff-0000-4000-8000-000000000003', 'DE');
INSERT INTO mb_recording SELECT ('c0000000-0000-4000-8000-0000000000' || lpad(n::text, 2, '0'))::uuid, NULL,
  'Song ' || n, 60000 FROM generate_series(1, 6) n;
-- Song 2 repeats at the fourth position.
CREATE TEMP VIEW running AS SELECT p, ('c0000000-0000-4000-8000-0000000000' ||
  lpad((CASE p WHEN 4 THEN 2 WHEN 5 THEN 4 ELSE p END)::text, 2, '0'))::uuid AS rec FROM generate_series(1, 5) p;
INSERT INTO mb_track SELECT r, rec, 1, p FROM running,
  unnest(ARRAY['11111111-0000-4000-8000-000000000001', 'ffffffff-0000-4000-8000-000000000003']::uuid[]) r;
INSERT INTO mb_track SELECT '22222222-0000-4000-8000-000000000002', rec, CASE WHEN p <= 2 THEN 1 ELSE 2 END,
  CASE WHEN p <= 2 THEN p ELSE p - 2 END FROM running;
INSERT INTO mb_track SELECT r, ('c0000000-0000-4000-8000-0000000000' || lpad(n::text, 2, '0'))::uuid, 1, n - 4
  FROM generate_series(5, 6) n,
  unnest(ARRAY['33333333-0000-4000-8000-000000000003', '44444444-0000-4000-8000-000000000004']::uuid[]) r;
";

/// What is published: three positions of the two-disc release (not the repeat at
/// 2-2, not 2-3), the last song of the one-disc release, and the explicit album.
fn published() -> Playable {
    [
        (1, TWO_DISCS, (1, 1), "t-2-11"),
        (2, TWO_DISCS, (1, 2), "t-2-12"),
        (3, TWO_DISCS, (2, 1), "t-2-21"),
        (4, ONE_DISC, (1, 5), "t-1-15"),
        (5, EXPLICIT, (1, 1), "t-e-11"),
        (6, EXPLICIT, (1, 2), "t-e-12"),
    ]
    .into_iter()
    .map(|(n, release, position, track)| {
        let audio = Audio {
            release: Some(release.into()),
            track_id: Some(track.into()),
            position: Some(position),
        };
        (song(n), audio)
    })
    .collect()
}

/// The mirror above, vouching for any title it prints.
async fn fixture() -> tokio_postgres::Client {
    let db = connect().await;
    db.batch_execute(FIXTURE).await.unwrap();
    (db.batch_execute(crate::catalogue::checkpoints::CONFIRMED)
        .await)
        .unwrap();
    db
}

fn render(page: Page, hidden: bool) -> Value {
    let (titles, plays) = (Titles::default(), Plays::default());
    page.render(&published(), &titles, hidden, &plays, &Credits::default())
}

async fn open(db: &tokio_postgres::Client, mbid: &str, hidden: bool) -> Value {
    let page = read(db, Kind::ReleaseGroup, mbid, None).await.unwrap();
    render(page.expect("the album exists"), hidden)
}

fn shown(album: &Value) -> String {
    let a = &album["album"];
    format!("{} {} {}", a["title"], a["release_mbid"], a["art_url"])
}

/// disc-position song release, then the copy it plays or `-`, `other` when only
/// another release has the song.
fn rows(album: &Value) -> Vec<String> {
    let rows = album["tracks"].as_array().cloned().unwrap_or_default();
    rows.iter()
        .map(|t| {
            let play = t["track_id"].as_str().unwrap_or("-");
            let other = if t["other_version"] == true {
                " other"
            } else {
                ""
            };
            format!(
                "{}-{} {} {} {play}{other}",
                t["medium_no"],
                t["track_no"],
                t["title"].as_str().unwrap_or_default(),
                &t["release_mbid"].as_str().unwrap_or_default()[..8],
            )
        })
        .collect()
}

/// Other versions as the page links them: release, title, songs, playable.
fn versions(album: &Value) -> Vec<String> {
    let rows = album["versions"].as_array().cloned().unwrap_or_default();
    rows.iter()
        .map(|v| {
            format!(
                "{} {} {}/{}",
                &v["release_mbid"].as_str().unwrap_or_default()[..8],
                v["title"].as_str().unwrap_or_default(),
                v["playable_count"],
                v["track_count"],
            )
        })
        .collect()
}

#[tokio::test]
async fn each_release_shows_its_own_title_discs_positions_and_copies() {
    let db = fixture().await;
    let all = [
        "11111111 Stations 1/5",
        "22222222 Stations 3/5",
        "ffffffff Stations 0/5",
    ];

    let two = open(&db, TWO_DISCS, false).await;
    assert_eq!(
        shown(&two),
        format!("\"Stations\" \"{TWO_DISCS}\" \"/v1/releases/{TWO_DISCS}/art\"")
    );
    assert_eq!(
        rows(&two),
        [
            "1-1 Song 1 22222222 t-2-11",
            "1-2 Song 2 22222222 t-2-12",
            "2-1 Song 3 22222222 t-2-21",
            // The repeat is not published at its own position, and the last song only on another release.
            "2-2 Song 2 22222222 - other",
            "2-3 Song 4 22222222 - other",
        ]
    );
    assert_eq!(versions(&two), all);
    let hidden = open(&db, TWO_DISCS, true).await;
    assert_eq!(rows(&hidden), rows(&two)[..3]);
    // The twin has nothing to play, so it is listed only while it is the release that is open.
    assert_eq!(versions(&hidden), all[..2]);

    // Identical title, discs and songs, a different release: none of the others' copies.
    let twin = open(&db, TWIN, false).await;
    assert_eq!(
        shown(&twin),
        format!("\"Stations\" \"{TWIN}\" \"/v1/releases/{TWIN}/art\"")
    );
    assert!(rows(&twin).iter().all(|r| r.contains(" ffffffff - other")));
    assert_eq!(versions(&twin), all);
    let twin_hidden = open(&db, TWIN, true).await;
    assert_eq!(rows(&twin_hidden), Vec::<String>::new());
    assert_eq!(shown(&twin_hidden), shown(&twin));
    assert_eq!(versions(&twin_hidden), all);

    let one = open(&db, ONE_DISC, false).await;
    assert_eq!(
        rows(&one),
        [
            "1-1 Song 1 11111111 - other",
            "1-2 Song 2 11111111 - other",
            "1-3 Song 3 11111111 - other",
            "1-4 Song 2 11111111 - other",
            "1-5 Song 4 11111111 t-1-15",
        ]
    );

    // The album link without a release opens the edition with the most to play.
    let group = open(&db, STATIONS, false).await;
    assert_eq!(shown(&group), shown(&two));
}

#[tokio::test]
async fn clean_and_explicit_keep_their_own_titles_and_copies() {
    let db = fixture().await;
    let explicit = open(&db, EXPLICIT, false).await;
    assert_eq!(
        shown(&explicit),
        format!("\"Loud\" \"{EXPLICIT}\" \"/v1/releases/{EXPLICIT}/art\"")
    );
    assert_eq!(
        rows(&explicit),
        ["1-1 Song 5 33333333 t-e-11", "1-2 Song 6 33333333 t-e-12"]
    );
    let clean = open(&db, CLEAN, false).await;
    assert_eq!(
        shown(&clean),
        format!("\"Loud (Clean)\" \"{CLEAN}\" \"/v1/releases/{CLEAN}/art\"")
    );
    assert_eq!(
        rows(&clean),
        ["1-1 Song 5 44444444 - other", "1-2 Song 6 44444444 - other"]
    );
    assert_eq!(
        versions(&clean),
        ["33333333 Loud 2/2", "44444444 Loud (Clean) 0/2"]
    );
    let clean_hidden = open(&db, CLEAN, true).await;
    assert_eq!(shown(&clean_hidden), shown(&clean));
    assert_eq!(rows(&clean_hidden), Vec::<String>::new());
    assert_eq!(versions(&clean_hidden), versions(&clean));
    assert_eq!(shown(&open(&db, LOUD, false).await), shown(&explicit));
}

/// Identical twins (one disc of five, one year, the same songs) carry only the
/// disambiguation MusicBrainz gives each, verbatim. A version without one is never
/// named after its twin, and naming changes neither the default edition nor the order.
#[tokio::test]
async fn each_version_carries_only_its_own_disambiguation() {
    let mut db = fixture().await;
    let named = |album: &Value| -> Vec<String> {
        let rows = album["versions"].as_array().cloned().unwrap_or_default();
        rows.iter()
            .map(|v| {
                format!(
                    "{} {}",
                    &v["release_mbid"].as_str().unwrap_or_default()[..8],
                    v["disambiguation"].as_str().unwrap_or("-")
                )
            })
            .collect()
    };
    let label = |mbid: &str, value: &str| {
        format!("UPDATE mb_release SET disambiguation = {value} WHERE mbid = '{mbid}'")
    };
    let before = open(&db, STATIONS, false).await;
    // A mirror without the column names nothing.
    let unnamed = ["11111111 -", "22222222 -", "ffffffff -"];
    assert_eq!(named(&before), unnamed);

    let column = "ALTER TABLE mb_release ADD COLUMN disambiguation text";
    db.batch_execute(column).await.unwrap();
    assert_eq!(named(&open(&db, STATIONS, false).await), unnamed);

    db.batch_execute(&label(TWIN, "'clean'")).await.unwrap();
    let one_named = open(&db, STATIONS, false).await;
    assert_eq!(
        named(&one_named),
        ["11111111 -", "22222222 -", "ffffffff clean"]
    );
    assert_eq!(shown(&one_named), shown(&before));
    assert_eq!(versions(&one_named), versions(&before));
    assert_eq!(one_named["album"].get("disambiguation"), None);
    // The chosen release keeps its label even with every track hidden.
    let twin = open(&db, TWIN, true).await;
    assert_eq!(named(&twin), named(&one_named));
    assert_eq!(twin["album"]["disambiguation"], "clean");

    // Two say the same: each shows what MusicBrainz says, nothing is reconciled.
    db.batch_execute(&label(ONE_DISC, "'clean'")).await.unwrap();
    assert_eq!(
        named(&open(&db, STATIONS, false).await),
        ["11111111 clean", "22222222 -", "ffffffff clean"]
    );

    // A member finding the album to request it sees the same names.
    let hits = (crate::track_requests::search_releases_on(&mut db, "Stations").await).unwrap();
    let hits: Vec<_> = (hits.iter())
        .map(|h| {
            format!(
                "{} {}",
                &h.mbid[..8],
                h.disambiguation.as_deref().unwrap_or("-")
            )
        })
        .collect();
    assert_eq!(hits, ["11111111 clean", "22222222 -", "ffffffff clean"]);
    for (release, name) in [(TWIN, Some("clean")), (TWO_DISCS, None)] {
        let (hit, _) = (crate::track_requests::release_on(&db, release).await)
            .unwrap()
            .unwrap();
        assert_eq!(
            (hit.mbid.as_str(), hit.disambiguation.as_deref()),
            (release, name)
        );
    }
}

#[tokio::test]
async fn cards_and_the_artist_page_link_the_release_they_describe() {
    let db = fixture().await;
    let pages = group_editions(&db, &[STATIONS, LOUD]).await.unwrap();
    let covers: Vec<_> = (pages.into_iter())
        .map(|p| p.shown_playable(&published()))
        .collect();
    assert_eq!(
        covers,
        [
            (Some(TWO_DISCS.to_owned()), true),
            (Some(EXPLICIT.to_owned()), true)
        ]
    );

    let cards = |only: Option<Playable>| {
        let db = &db;
        async move {
            let page = read(db, Kind::Artist, ARTIST, only.as_ref())
                .await
                .unwrap()
                .expect("the artist exists");
            let json = render(page, only.is_some());
            (json["albums"]
                .as_array()
                .cloned()
                .unwrap_or_default()
                .iter())
            .map(|a| {
                format!(
                    "{} {} {}",
                    a["title"].as_str().unwrap_or_default(),
                    &a["release_mbid"].as_str().unwrap_or_default()[..8],
                    a["art_url"].as_str().unwrap_or_default()
                        == format!(
                            "/v1/releases/{}/art",
                            a["release_mbid"].as_str().unwrap_or_default()
                        ),
                )
            })
            .collect::<Vec<_>>()
        }
    };
    // Each album has one card, for its first release or the first that plays.
    let first = ["Loud 33333333 true", "Stations 11111111 true"];
    assert_eq!(cards(None).await, first);
    assert_eq!(cards(Some(published())).await, first);
    let held = |n, release: &str, position| {
        let audio = Audio {
            release: Some(release.into()),
            track_id: None,
            position: Some(position),
        };
        Some(Playable::from_iter([(song(n), audio)]))
    };
    assert_eq!(
        cards(held(1, TWO_DISCS, (1, 1))).await,
        ["Stations 22222222 true"]
    );
    assert_eq!(cards(held(5, CLEAN, (1, 1))).await, ["Loud 44444444 true"]);
    // A song the release repeats plays only at its own place. One it holds once can be renumbered.
    assert_eq!(
        cards(held(2, TWIN, (1, 4))).await,
        ["Stations ffffffff true"]
    );
    assert_eq!(cards(held(2, TWIN, (3, 9))).await, [""; 0]);
    assert_eq!(
        cards(held(1, TWIN, (3, 9))).await,
        ["Stations ffffffff true"]
    );
}

#[tokio::test]
async fn a_stale_selection_follows_the_mirror_and_never_borrows_another_copy() {
    let db = fixture().await;
    // MusicBrainz merges the twin into the one-disc release. The mirror holds no
    // release redirects, so the old link finds nothing rather than another edition.
    db.batch_execute(&format!(
        "DELETE FROM mb_track WHERE release_mbid = '{TWIN}'; DELETE FROM mb_release WHERE mbid = '{TWIN}';"
    ))
    .await
    .unwrap();
    assert!(read(&db, Kind::ReleaseGroup, TWIN, None)
        .await
        .unwrap()
        .is_none());
    let two = open(&db, TWO_DISCS, false).await;
    assert_eq!(
        versions(&two),
        ["11111111 Stations 1/5", "22222222 Stations 3/5"]
    );

    // The release whose copy plays the last song is deleted: its copy is not lent
    // to the two-disc release, which still lacks that song.
    db.batch_execute(&format!(
        "DELETE FROM mb_track WHERE release_mbid = '{ONE_DISC}'; DELETE FROM mb_release WHERE mbid = '{ONE_DISC}';"
    ))
    .await
    .unwrap();
    let two = open(&db, TWO_DISCS, false).await;
    assert_eq!(rows(&two)[4], "2-3 Song 4 22222222 - other");
    assert_eq!(versions(&two), ["22222222 Stations 3/5"]);

    // An editor renumbers two songs. Song 3 is on the release once, so its copy
    // still plays. Song 2 is on it twice, and its copy was published at a position
    // the release no longer lists, so it plays at neither.
    db.batch_execute(&format!(
        "UPDATE mb_track SET track_no = 9 WHERE release_mbid = '{TWO_DISCS}' AND medium_no = 2 AND track_no = 1;
         UPDATE mb_track SET track_no = 8 WHERE release_mbid = '{TWO_DISCS}' AND medium_no = 1 AND track_no = 2;"
    ))
    .await
    .unwrap();
    let moved = open(&db, TWO_DISCS, false).await;
    let plays = |page: &Value| -> Vec<String> {
        let tracks = page["tracks"].as_array().unwrap().iter();
        tracks
            .map(|t| format!("{}-{} {}", t["medium_no"], t["track_no"], t["track_id"]))
            .collect()
    };
    assert_eq!(
        plays(&moved),
        [
            "1-1 \"t-2-11\"",
            "1-8 null",
            "2-2 null",
            "2-3 null",
            "2-9 \"t-2-21\""
        ]
    );
    assert_eq!(versions(&moved), ["22222222 Stations 2/5"]);

    // The group is merged into another: the release keeps its own title, songs and copies.
    db.batch_execute(&format!(
        "UPDATE mb_release SET release_group_mbid = '{LOUD}' WHERE mbid = '{TWO_DISCS}';"
    ))
    .await
    .unwrap();
    let merged = open(&db, TWO_DISCS, false).await;
    assert_eq!(shown(&merged), shown(&two));
    assert_eq!(rows(&merged), rows(&moved));
    assert_eq!(
        versions(&merged),
        [
            "22222222 Stations 2/5",
            "33333333 Loud 2/2",
            "44444444 Loud (Clean) 0/2"
        ]
    );
}

/// Each row's recording and release, as Request sends them.
fn targets(album: &Value) -> Vec<String> {
    let rows = album["tracks"].as_array().cloned().unwrap_or_default();
    (rows.iter())
        .map(|t| format!("{} {}", t["mbid"], t["release_mbid"]))
        .collect()
}

#[tokio::test]
async fn each_row_shows_the_title_its_release_prints() {
    let db = fixture().await;
    let pages = [TWO_DISCS, ONE_DISC, CLEAN, EXPLICIT, STATIONS];
    let read_all = async |hidden: bool| {
        let mut all = Vec::new();
        for mbid in pages {
            all.push(open(&db, mbid, hidden).await);
        }
        all
    };
    // Before the mirror has the column, and with it present but empty, nothing changes.
    let absent = [read_all(false).await, read_all(true).await];
    db.batch_execute("ALTER TABLE mb_track ADD COLUMN IF NOT EXISTS title text")
        .await
        .unwrap();
    assert_eq!([read_all(false).await, read_all(true).await], absent);

    // A repeat named apart on the second disc, the one-disc release's own name for its first
    // song, and the clean edition's names. The explicit album and every other row print the
    // recording's title (NULL).
    let publish = format!(
        "UPDATE mb_track SET title = 'Song 2 (Reprise)' WHERE release_mbid = '{TWO_DISCS}' AND medium_no = 2 AND track_no = 2;
         UPDATE mb_track SET title = 'Song 1 (Single Version)' WHERE release_mbid = '{ONE_DISC}' AND track_no = 1;
         UPDATE mb_track SET title = 'Song 5 (Clean)' WHERE release_mbid = '{CLEAN}' AND track_no = 1;
         UPDATE mb_track SET title = 'Song 6 (Clean)' WHERE release_mbid = '{CLEAN}' AND track_no = 2;"
    );
    db.batch_execute(&publish).await.unwrap();
    let published = [read_all(false).await, read_all(true).await];
    for (hidden, before) in [false, true].into_iter().zip(&absent) {
        let titled = read_all(hidden).await;
        for (page, was) in titled.iter().zip(before) {
            // Titles never choose: the same release opens, with the same versions, songs and requests.
            assert_eq!(shown(page), shown(was));
            assert_eq!(versions(page), versions(was));
            assert_eq!(targets(page), targets(was));
            assert_eq!(
                page["tracks"].as_array().map(Vec::len),
                was["tracks"].as_array().map(Vec::len)
            );
        }
        let [two, one, clean, explicit, group] = &titled[..] else {
            unreachable!()
        };
        let mut want_two = vec![
            "1-1 Song 1 22222222 t-2-11",
            "1-2 Song 2 22222222 t-2-12",
            "2-1 Song 3 22222222 t-2-21",
            "2-2 Song 2 (Reprise) 22222222 - other",
            "2-3 Song 4 22222222 - other",
        ];
        if hidden {
            want_two.truncate(3);
        }
        assert_eq!(rows(two), want_two);
        assert_eq!(rows(group), want_two);
        let want_one = [
            "1-1 Song 1 (Single Version) 11111111 - other",
            "1-5 Song 4 11111111 t-1-15",
        ];
        let one_rows = rows(one);
        assert_eq!(
            one_rows.first().map(String::as_str),
            Some(if hidden { want_one[1] } else { want_one[0] })
        );
        assert_eq!(one_rows.last().map(String::as_str), Some(want_one[1]));
        let want_clean = [
            "1-1 Song 5 (Clean) 44444444 - other",
            "1-2 Song 6 (Clean) 44444444 - other",
        ];
        assert_eq!(
            rows(clean),
            if hidden {
                Vec::new()
            } else {
                want_clean.map(String::from).to_vec()
            }
        );
        assert_eq!(
            rows(explicit),
            ["1-1 Song 5 33333333 t-e-11", "1-2 Song 6 33333333 t-e-12"]
        );
    }

    // Lists keyed by song and release (top songs, playlists) take its first position's title.
    for (n, release, want) in [
        (2, TWO_DISCS, "Song 2"),
        (1, ONE_DISC, "Song 1 (Single Version)"),
        (5, CLEAN, "Song 5 (Clean)"),
        (5, EXPLICIT, "Song 5"),
    ] {
        let named = titles(&db, &[format!("{} {release}", song(n))])
            .await
            .unwrap();
        assert_eq!(named[&song(n)].0, want);
    }

    // A corrected title shows on the next read; a cleared one falls back to the recording's.
    db.batch_execute(&format!(
        "UPDATE mb_track SET title = 'Song 2 (Encore)' WHERE release_mbid = '{TWO_DISCS}' AND medium_no = 2 AND track_no = 2;
         UPDATE mb_track SET title = NULL WHERE release_mbid = '{CLEAN}' AND track_no = 2;"
    ))
    .await
    .unwrap();
    assert_eq!(
        rows(&open(&db, TWO_DISCS, false).await)[3],
        "2-2 Song 2 (Encore) 22222222 - other"
    );
    assert_eq!(
        rows(&open(&db, CLEAN, false).await),
        [
            "1-1 Song 5 (Clean) 44444444 - other",
            "1-2 Song 6 44444444 - other"
        ]
    );

    // Rolling back the title load keeps the column and clears the titles: every page reads as before
    // them. Going forward again, the same titles read as they did.
    db.batch_execute("UPDATE mb_track SET title = NULL WHERE title IS NOT NULL")
        .await
        .unwrap();
    assert_eq!([read_all(false).await, read_all(true).await], absent);
    db.batch_execute(&publish).await.unwrap();
    assert_eq!([read_all(false).await, read_all(true).await], published);

    // Without the column at all, every page reads as it did before it came.
    db.batch_execute("ALTER TABLE mb_track DROP COLUMN title")
        .await
        .unwrap();
    assert_eq!([read_all(false).await, read_all(true).await], absent);
}

#[tokio::test]
async fn track_lists_by_release_show_each_position_s_printed_title() {
    use crate::catalogue::{release_tracks_statement, track_titles, tracks_list_statement};
    let db = fixture().await;
    let titles = track_titles(&db).await;
    db.batch_execute(&format!(
        "ALTER TABLE mb_track ADD COLUMN IF NOT EXISTS title text;
         UPDATE mb_track SET title = 'Song 2 (Reprise)' WHERE release_mbid = '{TWO_DISCS}' AND medium_no = 2 AND track_no = 2;"
    ))
    .await
    .unwrap();
    let listed = |rows: Vec<tokio_postgres::Row>| -> Vec<String> {
        (rows.iter())
            .map(|r| {
                let (disc, at): (i16, i16) = (r.get("medium_no"), r.get("track_no"));
                format!("{disc}-{at} {}", r.get::<_, String>("title"))
            })
            .collect()
    };
    let release = db
        .query_typed(
            release_tracks_statement(titles),
            &[(&TWO_DISCS, Type::TEXT), (&1000_i64, Type::INT8)],
        )
        .await
        .unwrap();
    assert_eq!(
        listed(release),
        [
            "1-1 Song 1",
            "1-2 Song 2",
            "2-1 Song 3",
            "2-2 Song 2 (Reprise)",
            "2-3 Song 4"
        ]
    );
    let (releases, recordings) = (vec![TWO_DISCS.to_owned()], vec![song(2)]);
    let saved = db
        .query_typed(
            tracks_list_statement(titles),
            &[
                (&releases, Type::TEXT_ARRAY),
                (&recordings, Type::TEXT_ARRAY),
                (&10_i64, Type::INT8),
            ],
        )
        .await
        .unwrap();
    assert_eq!(listed(saved), ["1-2 Song 2", "2-2 Song 2 (Reprise)"]);
}

#[tokio::test]
async fn an_edition_title_shows_only_while_the_mirror_confirms_it() {
    use crate::catalogue::checkpoints::{unreadable, STEPS};
    use crate::catalogue::{
        recording_occurrence_statement, release_tracks_statement, track_titles,
    };
    let db = fixture().await;
    db.batch_execute(&format!(
        "ALTER TABLE mb_track ADD COLUMN IF NOT EXISTS title text;
         UPDATE mb_track SET title = 'Song 2 (Reprise)' WHERE release_mbid = '{TWO_DISCS}' AND medium_no = 2 AND track_no = 2;
         UPDATE mb_track SET title = 'Song 5 (Clean)' WHERE release_mbid = '{CLEAN}' AND track_no = 1;
         UPDATE mb_track SET title = 'Song 5 (Explicit)' WHERE release_mbid = '{EXPLICIT}' AND track_no = 1;
         UPDATE mb_track SET title = 'Song 1 (Single Version)' WHERE release_mbid = '{ONE_DISC}' AND track_no = 1;"
    ))
    .await
    .unwrap();
    // The two editions of song 5 as a member picks tracks to request on each.
    let picked = async |release: &str| {
        let (_, tracks) = (crate::track_requests::release_on(&db, release).await)
            .unwrap()
            .unwrap();
        let t = &tracks[0];
        let id = if t.recording_mbid == song(5) {
            "song 5"
        } else {
            "?"
        };
        format!("{id} {}-{} {}", t.medium_no, t.track_no, t.title)
    };
    // The album, a list keyed by song and release, a release's tracks and a song's own page.
    let read = async || {
        let album = rows(&open(&db, TWO_DISCS, false).await);
        let clean = rows(&open(&db, CLEAN, false).await);
        let listed = titles(&db, &[format!("{} {CLEAN}", song(5))])
            .await
            .unwrap();
        let shown = track_titles(&db).await;
        let release = db
            .query_typed(
                release_tracks_statement(shown),
                &[(&TWO_DISCS, Type::TEXT), (&1000_i64, Type::INT8)],
            )
            .await
            .unwrap();
        let own = db
            .query_typed(
                recording_occurrence_statement(shown),
                &[(&song(1), Type::TEXT)],
            )
            .await
            .unwrap();
        [
            album[3].clone(),
            clean[0].clone(),
            listed[&song(5)].0.clone(),
            release[3].get("title"),
            own[0].get("title"),
            picked(CLEAN).await,
            picked(EXPLICIT).await,
        ]
    };
    let confirmed = [
        "2-2 Song 2 (Reprise) 22222222 - other",
        "1-1 Song 5 (Clean) 44444444 - other",
        "Song 5 (Clean)",
        "Song 2 (Reprise)",
        "Song 1 (Single Version)",
        "song 5 1-1 Song 5 (Clean)",
        "song 5 1-1 Song 5 (Explicit)",
    ];
    let recorded = [
        "2-2 Song 2 22222222 - other",
        "1-1 Song 5 44444444 - other",
        "Song 5",
        "Song 2",
        "Song 1",
        "song 5 1-1 Song 5",
        "song 5 1-1 Song 5",
    ];
    let mut wrong = Vec::new();
    for (step, sql, shown) in STEPS {
        db.batch_execute(sql).await.unwrap();
        let want = if shown { confirmed } else { recorded };
        let got = read().await;
        if got != want {
            wrong.push(format!("{step}: {got:?}"));
        }
    }
    db.batch_execute(&format!("BEGIN; {}", unreadable("nntune_titles_album", "")))
        .await
        .unwrap();
    let got = read().await;
    if got != recorded {
        wrong.push(format!("unreadable: {got:?}"));
    }
    db.batch_execute("ROLLBACK").await.unwrap();
    assert_eq!(read().await, confirmed, "readable again");
    assert_eq!(wrong, Vec::<String>::new());
}
