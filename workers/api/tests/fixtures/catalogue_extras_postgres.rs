// SQL cases for `catalogue_extras`: hand-built `mb_*` temp tables with the
// shapes of docs DATA-MODEL (PARITY-MB-DATA) and a few real-shaped rows.
use nntune_api::catalogue_extras::{Cursor, Extra};
use serde_json::{json, Value};

fn uuid(n: u32) -> String {
    format!("00000000-0000-4000-8000-0000000000{n:02}")
}

// @NN is `uuid(NN)`. Artists 01 Queen (group), 02 Freddie Mercury, 03 Brian May,
// 04 Smile (group), 05 Queen + Paul Rodgers, 06 Roy Thomas Baker, 07 a person
// with nothing else. Areas 10 UK, 11 London. Genres 20 rock, 21 glam rock, 22 jazz.
// Release group 30 with releases 31 (1975) and 32 (1974); group 33 has no rows
// beside its own. Labels 34, 35. Recordings 40 (credited), 41. Work 42.
const EXTRAS_SQL: &str = "
CREATE TEMP TABLE mb_release_group (mbid uuid PRIMARY KEY, name text, type text, artist_mbid uuid);
CREATE TEMP TABLE mb_area (mbid uuid PRIMARY KEY, name text NOT NULL, iso_3166_1 char(2));
CREATE TEMP TABLE mb_artist_info (artist_mbid uuid PRIMARY KEY, area_mbid uuid, begin_area_mbid uuid,
  begin_date date, begin_prec smallint, end_date date, end_prec smallint, ended boolean NOT NULL);
CREATE TEMP TABLE mb_artist_alias (artist_mbid uuid, name text, locale text NOT NULL DEFAULT '',
  is_primary boolean NOT NULL, PRIMARY KEY (artist_mbid, name, locale));
CREATE TEMP TABLE mb_genre (mbid uuid PRIMARY KEY, name text NOT NULL UNIQUE);
CREATE TEMP TABLE mb_artist_genre (artist_mbid uuid, genre_mbid uuid, PRIMARY KEY (artist_mbid, genre_mbid));
CREATE TEMP TABLE mb_release_group_info (release_group_mbid uuid PRIMARY KEY, first_release_date date,
  first_release_prec smallint, secondary_types smallint NOT NULL DEFAULT 0);
CREATE TEMP TABLE mb_release_info (release_mbid uuid PRIMARY KEY, release_date date, release_prec smallint, country char(2));
CREATE TEMP TABLE mb_label (mbid uuid PRIMARY KEY, name text NOT NULL);
CREATE TEMP TABLE mb_release_label (release_mbid uuid, label_mbid uuid, catalogue_number text NOT NULL DEFAULT '',
  PRIMARY KEY (release_mbid, label_mbid, catalogue_number));
CREATE TEMP TABLE mb_link_type (id smallint PRIMARY KEY, entity_pair text NOT NULL, name text NOT NULL);
CREATE TEMP TABLE mb_artist_recording (recording_mbid uuid, link_type smallint, artist_mbid uuid, detail text,
  PRIMARY KEY (recording_mbid, link_type, artist_mbid));
CREATE TEMP TABLE mb_work (mbid uuid PRIMARY KEY, name text NOT NULL, work_type text);
CREATE TEMP TABLE mb_recording_work (recording_mbid uuid, work_mbid uuid, PRIMARY KEY (recording_mbid, work_mbid));
CREATE TEMP TABLE mb_artist_work (work_mbid uuid, link_type smallint, artist_mbid uuid,
  PRIMARY KEY (work_mbid, link_type, artist_mbid));
CREATE TEMP TABLE mb_artist_relation (source_mbid uuid, target_mbid uuid, link_type smallint,
  PRIMARY KEY (source_mbid, target_mbid, link_type));
CREATE TEMP TABLE mb_artist_link (artist_mbid uuid, kind text NOT NULL, url text NOT NULL);

INSERT INTO mb_artist (mbid, name, type, country) VALUES
  ('@01', 'Queen', 'Group', 'GB'), ('@02', 'Freddie Mercury', 'Person', 'GB'),
  ('@03', 'Brian May', 'Person', 'GB'), ('@04', 'Smile', 'Group', 'GB'),
  ('@05', 'Queen + Paul Rodgers', 'Group', NULL), ('@06', 'Roy Thomas Baker', 'Person', 'GB'),
  ('@07', 'Nobody', NULL, NULL);
INSERT INTO mb_area VALUES ('@10', 'United Kingdom', 'GB'), ('@11', 'London', NULL);
INSERT INTO mb_artist_info VALUES ('@01', '@10', '@11', '1970-01-01', 4, NULL, NULL, false),
  ('@02', NULL, NULL, '1946-09-05', 10, '1991-11-24', 10, true);
INSERT INTO mb_artist_alias VALUES ('@01', 'Queen', '', true), ('@01', 'クイーン', 'ja', false),
  ('@01', 'Queen (band)', '', false);
INSERT INTO mb_genre VALUES ('@20', 'rock'), ('@21', 'glam rock'), ('@22', 'jazz');
INSERT INTO mb_artist_genre VALUES ('@01', '@20'), ('@01', '@21'), ('@03', '@20'), ('@04', '@20');
INSERT INTO mb_artist_link VALUES ('@01', 'official_site', 'https://www.queenonline.com/'),
  ('@01', 'shop', 'https://shop.example/queen');

INSERT INTO mb_link_type VALUES (1, 'artist-artist', 'member of band'), (2, 'artist-artist', 'collaboration'),
  (3, 'recording-artist', 'producer'), (4, 'recording-artist', 'instrument'), (5, 'work-artist', 'composer'),
  (6, 'recording-artist', 'vocal'), (7, 'recording-artist', 'tambourine wrangler'),
  (8, 'recording-artist', 'arranger'), (9, 'recording-artist', 'orchestrator'),
  (10, 'work-artist', 'lyricist'), (11, 'work-artist', 'translator');
-- 02 and 03 are members of 01; 03 also of 04; 01 collaborates with 05; 01 relates to itself.
INSERT INTO mb_artist_relation VALUES ('@02', '@01', 1), ('@03', '@01', 1), ('@03', '@04', 1),
  ('@01', '@05', 2), ('@01', '@01', 2);

INSERT INTO mb_release_group VALUES ('@30', 'A Night at the Opera', 'Album', '@01'), ('@33', 'Single', 'Single', NULL);
INSERT INTO mb_release_group_info VALUES ('@30', '1973-03-01', 7, 33);
INSERT INTO mb_release (mbid, title, release_type, year, artist_mbid, release_group_mbid) VALUES
  ('@31', 'A Night at the Opera', 'Album', 1975, '@01', '@30'),
  ('@32', 'A Night at the Opera', 'Album', 1974, '@01', '@30');
INSERT INTO mb_release_info VALUES ('@31', '1975-04-07', 10, 'GB'), ('@32', '1974-01-01', 7, 'XW');
INSERT INTO mb_label VALUES ('@34', 'EMI'), ('@35', 'Parlophone');
INSERT INTO mb_release_label VALUES ('@32', '@34', 'EMA 761'), ('@32', '@35', ''), ('@31', '@34', 'X');

INSERT INTO mb_recording VALUES ('@40', 'Bohemian Rhapsody', 354000), ('@41', 'Silence', 1000);
INSERT INTO mb_artist_recording VALUES ('@40', 3, '@06', NULL), ('@40', 4, '@03', 'guitar'),
  ('@40', 4, '@02', 'piano'), ('@40', 6, '@02', 'lead vocals'), ('@40', 7, '@07', NULL),
  ('@40', 8, '@03', 'strings'), ('@40', 9, '@03', 'choir'), ('@40', 9, '@02', NULL);
INSERT INTO mb_work VALUES ('@42', 'Bohemian Rhapsody', 'Song');
INSERT INTO mb_recording_work VALUES ('@40', '@42');
INSERT INTO mb_artist_work VALUES ('@42', 5, '@02'), ('@42', 10, '@02'), ('@42', 11, '@06');
";

async fn extras_store() -> impl Store {
    let mirror = mirror_client().await;
    let mut sql = EXTRAS_SQL.to_owned();
    for n in 1..=60 {
        sql = sql.replace(&format!("@{n:02}"), &uuid(n));
    }
    // The shared helper's `mb_recording` has no other columns than these.
    mirror.batch_execute(&sql).await.unwrap();
    catalogue_store_for_postgres_test(client(false).await, true, Ok(mirror), Default::default())
}

async fn read(extra: Extra) -> Option<Value> {
    extras_store().await.catalogue_extra(&extra).await.unwrap()
}

fn artist_ref(n: u32, name: &str, kind: Option<&str>, country: Option<&str>) -> Value {
    json!({"mbid": uuid(n), "name": name, "type": kind, "country": country})
}

#[tokio::test]
async fn artist_about_serves_facts_aliases_genres_and_official_links_only() {
    let about = read(Extra::ArtistAbout(uuid(1))).await.unwrap();
    assert_eq!(
        about,
        json!({
            "artist": artist_ref(1, "Queen", Some("Group"), Some("GB")),
            "area": {"mbid": uuid(10), "name": "United Kingdom", "iso_3166_1": "GB"},
            "begin_area": {"mbid": uuid(11), "name": "London", "iso_3166_1": null},
            "life_span": {"begin": "1970", "end": null, "ended": false},
            "aliases": [
                {"name": "Queen", "locale": null, "primary": true},
                {"name": "Queen (band)", "locale": null, "primary": false},
                {"name": "クイーン", "locale": "ja", "primary": false},
            ],
            "genres": [{"mbid": uuid(21), "name": "glam rock"}, {"mbid": uuid(20), "name": "rock"}],
            "links": [{"kind": "official_site", "url": "https://www.queenonline.com/"}],
        })
    );
    // Full-day precision and a closed life span.
    let about = read(Extra::ArtistAbout(uuid(2))).await.unwrap();
    assert_eq!(about["life_span"], json!({"begin": "1946-09-05", "end": "1991-11-24", "ended": true}));
    assert_eq!(about["area"], Value::Null);
    // An artist with no extras rows is still served, empty; an unknown one is not.
    let about = read(Extra::ArtistAbout(uuid(7))).await.unwrap();
    assert_eq!(
        about,
        json!({
            "artist": artist_ref(7, "Nobody", None, None),
            "area": null, "begin_area": null,
            "life_span": {"begin": null, "end": null, "ended": false},
            "aliases": [], "genres": [], "links": [],
        })
    );
    assert_eq!(read(Extra::ArtistAbout(uuid(59))).await, None);
}

#[tokio::test]
async fn related_artists_list_direct_relations_then_bands_sharing_a_member() {
    let related = |mbid, limit| read(Extra::ArtistRelated { mbid, limit });
    let items = related(uuid(1), 12).await.unwrap();
    let seen: Vec<(String, &str)> = items["items"]
        .as_array()
        .unwrap()
        .iter()
        .map(|i| (i["artist"]["name"].as_str().unwrap().to_owned(), i["reason"].as_str().unwrap()))
        .collect();
    // Members by name, the collaboration, then the band sharing Brian May; never itself.
    assert_eq!(
        seen,
        [
            ("Brian May".to_owned(), "member"),
            ("Freddie Mercury".to_owned(), "member"),
            ("Queen + Paul Rodgers".to_owned(), "collaboration"),
            ("Smile".to_owned(), "shares_member"),
        ]
    );
    assert_eq!(items["items"][0]["artist"], artist_ref(3, "Brian May", Some("Person"), Some("GB")));
    // The limit cuts the deterministic order.
    assert_eq!(related(uuid(1), 2).await.unwrap()["items"].as_array().unwrap().len(), 2);
    // A person's bands, and a collaboration seen from its other end.
    let bands = related(uuid(3), 12).await.unwrap();
    let names: Vec<_> = bands["items"].as_array().unwrap().iter().map(|i| (i["artist"]["name"].clone(), i["reason"].clone())).collect();
    assert_eq!(names, [(json!("Queen"), json!("group")), (json!("Smile"), json!("group"))]);
    assert_eq!(related(uuid(5), 12).await.unwrap()["items"][0]["reason"], "collaboration");
    // Known but unrelated is empty; unknown is not found.
    assert_eq!(related(uuid(7), 12).await, Some(json!({"items": []})));
    assert_eq!(related(uuid(59), 12).await, None);
}

#[tokio::test]
async fn genre_list_counts_artists_and_artists_page_by_name() {
    assert_eq!(
        read(Extra::Genres).await,
        Some(json!({"items": [
            {"mbid": uuid(21), "name": "glam rock", "artist_count": 1},
            {"mbid": uuid(20), "name": "rock", "artist_count": 3},
        ]}))
    );
    let page = |after| read(Extra::GenreArtists { mbid: uuid(20), limit: 2, after });
    let first = page(None).await.unwrap();
    assert_eq!(first["genre"], json!({"mbid": uuid(20), "name": "rock"}));
    assert_eq!(first["items"], json!([
        artist_ref(3, "Brian May", Some("Person"), Some("GB")),
        artist_ref(1, "Queen", Some("Group"), Some("GB")),
    ]));
    let next = first["next_cursor"].as_str().unwrap();
    let second = page(Cursor::decode(next)).await.unwrap();
    assert_eq!(second["items"], json!([artist_ref(4, "Smile", Some("Group"), Some("GB"))]));
    assert_eq!(second["next_cursor"], Value::Null);
    // A genre without artists is empty, not missing; an unknown one is missing.
    let empty = read(Extra::GenreArtists { mbid: uuid(22), limit: 30, after: None }).await.unwrap();
    assert_eq!(empty, json!({"genre": {"mbid": uuid(22), "name": "jazz"}, "items": [], "next_cursor": null}));
    assert_eq!(read(Extra::GenreArtists { mbid: uuid(59), limit: 30, after: None }).await, None);
}

#[tokio::test]
async fn release_info_names_types_dates_labels_and_the_artists_genres() {
    let group = read(Extra::ReleaseInfo(uuid(30))).await.unwrap();
    assert_eq!(
        group["release_group"],
        json!({
            "mbid": uuid(30), "primary_type": "Album", "secondary_types": ["Compilation", "Live"],
            "first_release_date": "1973-03", "first_release_sort": "1973-03-01",
        })
    );
    // The group names its earliest release; a release id names itself.
    assert_eq!(
        group["release"],
        json!({"mbid": uuid(32), "date": "1974-01", "country": "XW", "labels": [
            {"mbid": uuid(34), "name": "EMI", "catalogue_number": "EMA 761"},
            {"mbid": uuid(35), "name": "Parlophone", "catalogue_number": null},
        ]})
    );
    assert_eq!(group["genres"], json!([{"mbid": uuid(21), "name": "glam rock"}, {"mbid": uuid(20), "name": "rock"}]));
    let by_release = read(Extra::ReleaseInfo(uuid(31))).await.unwrap();
    assert_eq!(by_release["release_group"]["mbid"], uuid(30));
    assert_eq!(by_release["release"]["mbid"], uuid(31));
    assert_eq!(by_release["release"]["date"], "1975-04-07");
    // No info rows, no releases and no artist: still a page of nulls and empties.
    assert_eq!(
        read(Extra::ReleaseInfo(uuid(33))).await,
        Some(json!({
            "release_group": {"mbid": uuid(33), "primary_type": "Single", "secondary_types": [],
                              "first_release_date": null, "first_release_sort": null},
            "release": null, "genres": [],
        }))
    );
    assert_eq!(read(Extra::ReleaseInfo(uuid(59))).await, None);
}

#[tokio::test]
async fn track_credits_group_people_by_role_and_writers_by_work() {
    let credits = read(Extra::Credits(uuid(40))).await.unwrap();
    let person = |n, name, detail: Value| json!({"artist": {"mbid": uuid(n), "name": name}, "detail": detail});
    assert_eq!(
        credits,
        json!({
            "recording_mbid": uuid(40),
            "roles": [
                {"role": "vocal", "people": [person(2, "Freddie Mercury", json!("lead vocals"))]},
                {"role": "instrument", "people": [
                    person(3, "Brian May", json!("guitar")), person(2, "Freddie Mercury", json!("piano"))]},
                {"role": "producer", "people": [person(6, "Roy Thomas Baker", Value::Null)]},
                // `arranger` and `orchestrator` are one role; one person's details join.
                {"role": "arranger", "people": [
                    person(3, "Brian May", json!("strings, choir")), person(2, "Freddie Mercury", Value::Null)]},
                {"role": "other", "people": [person(7, "Nobody", Value::Null)]},
            ],
            "works": [{"mbid": uuid(42), "name": "Bohemian Rhapsody", "type": "Song", "writers": [
                {"role": "composer", "artist": {"mbid": uuid(2), "name": "Freddie Mercury"}},
                {"role": "lyricist", "artist": {"mbid": uuid(2), "name": "Freddie Mercury"}},
            ]}],
        })
    );
    assert_eq!(read(Extra::Credits(uuid(41))).await, Some(json!({"recording_mbid": uuid(41), "roles": [], "works": []})));
    assert_eq!(read(Extra::Credits(uuid(59))).await, None);
}
