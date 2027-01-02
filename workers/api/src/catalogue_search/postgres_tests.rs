use std::collections::BTreeSet;

use super::*;
use crate::listen_history::postgres_tests::connect;
use tokio_postgres::Transaction;

/// One searchable album per name, with an artist and a song of the same name, released
/// `offset` years from this one on a label named after it.
async fn seed(tx: &Transaction<'_>, albums: &[(&str, i32)]) {
    let (names, offsets): (Vec<&str>, Vec<i32>) = albums.iter().copied().unzip();
    tx.batch_execute(
        "CREATE TEMP TABLE album (release_group uuid, artist uuid, recording uuid, label uuid, title text, year int)
           ON COMMIT DROP",
    )
    .await
    .unwrap();
    tx.execute(
        "INSERT INTO album SELECT gen_random_uuid(), gen_random_uuid(), gen_random_uuid(),
           gen_random_uuid(), title, extract(year FROM now() AT TIME ZONE 'UTC')::int + offs
         FROM unnest($1::text[], $2::int[]) v (title, offs)",
        &[&names, &offsets],
    )
    .await
    .unwrap();
    tx.batch_execute(
        "CREATE TEMP TABLE edition ON COMMIT DROP AS
           SELECT gen_random_uuid() AS mbid, album.*, n FROM album, generate_series(1, 5) n;
         INSERT INTO public.mb_artist (mbid, name) SELECT artist, title FROM album;
         INSERT INTO public.mb_release_group (mbid, name, artist_mbid)
           SELECT release_group, title, artist FROM album;
         INSERT INTO public.mb_release (mbid, artist_mbid, title, year, release_group_mbid)
           SELECT mbid, artist, title, year, release_group FROM edition;
         INSERT INTO public.mb_recording (mbid, release_mbid, title)
           SELECT recording, mbid, title FROM edition WHERE n = 1;
         INSERT INTO public.mb_track (release_mbid, recording_mbid, medium_no, track_no)
           SELECT mbid, recording, 1, 1 FROM edition;
         INSERT INTO public.mb_label (mbid, name) SELECT label, title || ' Records' FROM album;
         INSERT INTO public.mb_release_label (release_mbid, label_mbid)
           SELECT mbid, label FROM edition;
         SELECT public.mb_refresh_search();",
    )
    .await
    .unwrap();
}

async fn search(tx: &Transaction<'_>, q: &str) -> SearchResults {
    let raw = url::form_urlencoded::Serializer::new(String::new())
        .append_pair("q", q)
        .finish();
    let query = parse_search_query(&raw).unwrap();
    search_mirror(tx, &query, None).await.unwrap()
}

/// PostgreSQL keeps a vowel sign, a tone mark or a joiner inside its word, in the lyrics and in the search.
#[tokio::test]
async fn a_line_of_lyrics_is_found_in_every_script() {
    let mut client = connect().await;
    let tx = client.transaction().await.unwrap();
    let lines = [
        ("क्या मैं सच्चा दोस्त हूँ", "क्या सच्चा दोस्त"),
        ("நான் என் நண்பன் தான்", "நான் என் நண்பன்"),
        ("আমার বন্ধু সত্যি আছে", "আমার বন্ধু সত্যি"),
        ("นี่ คือ เพื่อน ของ ฉัน", "นี่ คือ เพื่อน"),
        ("می\u{200c}خواهم با دوست بمانم", "می\u{200c}خواهم با دوست"),
        ("Zzuh-oh, don’t stop now", "zzuh oh DON'T stop"),
        ("zzla la don't stop now", "zzla-la don’t stop"),
        ("blue water tonight", "blue\u{200b}water tonight"),
        ("Мой синий фонарь", "мой синий фонарь\u{200b}"),
        ("quiet river rising", "quiet\u{200e} river rising"),
        ("three more days", "three\u{ad} more days"),
        ("می خواهم به خانه", "می\u{200c}خواهم به خانه"),
        ("cafe au lait", "cafe\u{301} au lait"),
    ];
    for (n, (line, _)) in (1i64..).zip(lines) {
        tx.execute(
            "INSERT INTO public.track_lyrics_index (track_id, lrclib_id, body)
             VALUES (gen_random_uuid(), $1, $2 || E'\nzzother line')",
            &[&n, &line],
        )
        .await
        .unwrap();
    }
    let mut missed = Vec::new();
    for (line, typed) in lines {
        let raw = url::form_urlencoded::Serializer::new(String::new())
            .append_pair("q", typed)
            .finish();
        let query = crate::lyrics_search::parse_lyrics_query(&raw).unwrap();
        let found = crate::lyrics_search::matches(&tx, &query, None)
            .await
            .unwrap();
        if !matches!(&found[..], [(_, snippet)] if snippet == line) {
            missed.push((typed, found));
            continue;
        }
        // `playable=1` keeps the songs the caller can play, and no other.
        let playable = [(found[0].0.clone(), None)].into_iter().collect();
        let only = crate::lyrics_search::EveryPlayable::new(playable);
        for (only, kept) in [(only, &found[..]), (Default::default(), &[])] {
            let shown = crate::lyrics_search::matches(&tx, &query, Some(&only))
                .await
                .unwrap();
            assert_eq!(shown, kept, "{typed}");
        }
    }
    assert_eq!(missed, []);
}

fn set<'a>(titles: impl IntoIterator<Item = &'a str>) -> BTreeSet<String> {
    titles.into_iter().map(str::to_owned).collect()
}

/// The mirror as it was before 0105, whatever this database has applied: no edition titles
/// and no index of them (both come back with the transaction's rollback). Locks first, so
/// tests seeding beside this one wait instead of deadlocking.
async fn before_titles(tx: &Transaction<'_>) {
    tx.batch_execute(
        "LOCK TABLE public.mb_track IN ACCESS EXCLUSIVE MODE;
         DROP VIEW IF EXISTS public.mb_search_edition;
         ALTER TABLE public.mb_track DROP COLUMN IF EXISTS title;",
    )
    .await
    .unwrap();
}

/// After migration 0105: the column, empty.
const TITLES: &str = "ALTER TABLE public.mb_track ADD COLUMN IF NOT EXISTS title text";
/// The edition index waiting for a mirror migration.
const EDITION_INDEX: &str = include_str!("../../tests/fixtures/mb_search_edition.sql");

/// An album `name` of `releases` releases (MBIDs `md5(name || 'release' || n)`), each holding
/// the song "`name` Song" at 1-1; the first holds it again at 2-1.
async fn seed_group(tx: &Transaction<'_>, name: &str, releases: i32) {
    for sql in [
        "INSERT INTO public.mb_artist (mbid, name) VALUES (md5($1 || 'artist')::uuid, $1 || ' Band')",
        "INSERT INTO public.mb_release_group (mbid, name, artist_mbid)
           VALUES (md5($1 || 'group')::uuid, $1, md5($1 || 'artist')::uuid)",
        "INSERT INTO public.mb_release (mbid, artist_mbid, title, year, release_group_mbid)
           SELECT md5($1 || 'release' || n)::uuid, md5($1 || 'artist')::uuid, $1, 2001,
                  md5($1 || 'group')::uuid FROM generate_series(1, $2) n",
        "INSERT INTO public.mb_recording (mbid, release_mbid, title)
           VALUES (md5($1 || 'song')::uuid, md5($1 || 'release1')::uuid, $1 || ' Song')",
        "INSERT INTO public.mb_track (release_mbid, recording_mbid, medium_no, track_no)
           SELECT md5($1 || 'release' || n)::uuid, md5($1 || 'song')::uuid, 1, 1 FROM generate_series(1, $2) n
           UNION ALL SELECT md5($1 || 'release1')::uuid, md5($1 || 'song')::uuid, 2, 1",
    ] {
        match sql.contains("$2") {
            true => tx.execute(sql, &[&name, &releases]).await.unwrap(),
            false => tx.execute(sql, &[&name]).await.unwrap(),
        };
    }
}

async fn release(tx: &Transaction<'_>, name: &str, n: i32) -> String {
    let row = tx
        .query_one(
            "SELECT md5($1 || 'release' || $2)::uuid::text",
            &[&name, &n.to_string()],
        )
        .await
        .unwrap();
    row.get(0)
}

#[tokio::test]
async fn tag_new_finds_only_releases_of_this_calendar_year() {
    let mut client = connect().await;
    let tx = client.transaction().await.unwrap();
    seed(
        &tx,
        &[("Zzqx Last", -1), ("Zzqx This", 0), ("Zzqx Next", 1)],
    )
    .await;

    let found = search(&tx, "zzqx tag:new").await;

    assert_eq!(
        set(found.albums.iter().map(|a| &*a.title)),
        set(["Zzqx This"])
    );
    assert_eq!(
        set(found.tracks.iter().map(|t| &*t.title)),
        set(["Zzqx This"])
    );
}

#[tokio::test]
async fn a_turkish_capital_i_with_a_dot_finds_the_names_that_have_it() {
    let mut client = connect().await;
    let tx = client.transaction().await.unwrap();
    seed(&tx, &[("İzzmir", 0), ("İzzmir'de", 0)]).await;
    // Fuzzy matching off, so only what a query spells can be found.
    tx.batch_execute("SET LOCAL pg_trgm.similarity_threshold = 1")
        .await
        .unwrap();

    let mut wrong = Vec::new();
    for (typed, names) in [
        ("izzmir", &["İzzmir", "İzzmir'de"][..]),
        ("İzzmir", &["İzzmir", "İzzmir'de"]),
        ("İZZMİR", &["İzzmir", "İzzmir'de"]),
        ("izzmir'de", &["İzzmir'de"]),
        ("İzzmir'de", &["İzzmir'de"]),
    ] {
        let expected = set(names.iter().copied());
        let found = search(&tx, typed).await;
        let suggest = crate::catalogue_suggest::parse_suggest_query(&format!("q={typed}")).unwrap();
        let suggested = crate::catalogue_suggest::suggest_mirror(&tx, &suggest)
            .await
            .unwrap();
        let tagged = search(&tx, &format!("artist:{typed}")).await;
        for (place, titles) in [
            ("artists", set(found.artists.iter().map(|a| &*a.name))),
            ("albums", set(found.albums.iter().map(|a| &*a.title))),
            ("songs", set(found.tracks.iter().map(|t| &*t.title))),
            ("suggest", set(suggested.iter().map(|s| &*s.title))),
            ("artist:", set(tagged.tracks.iter().map(|t| &*t.title))),
        ] {
            if titles != expected {
                wrong.push(format!("{typed} in {place}: {titles:?}"));
            }
        }
    }
    assert_eq!(wrong, Vec::<String>::new());
}

#[tokio::test]
async fn a_separate_combining_dot_distinguishes_two_artists() {
    let mut client = connect().await;
    let tx = client.transaction().await.unwrap();
    let dotted = "I\u{307}pekli";
    seed(&tx, &[(dotted, 0), ("Ipekli", 0)]).await;

    for typed in [dotted, "i\u{307}pekli"] {
        for prefix in ["", "artist:", "album:", "track:"] {
            let q = format!("{prefix}{typed}");
            let found = search(&tx, &q).await;
            assert_eq!(
                set(found.tracks.iter().map(|t| &*t.title)),
                set([dotted]),
                "{q}"
            );
        }
    }
}

#[tokio::test]
async fn a_capital_dotted_i_finds_the_same_title_on_libc_and_icu() {
    let mut client = connect().await;
    let tx = client.transaction().await.unwrap();
    seed(&tx, &[("İzmir", 0), ("Ixzmir", 0)]).await;

    for q in ["İzmir", "artist:İzmir"] {
        let found = search(&tx, q).await;
        assert_eq!(
            set(found.albums.iter().map(|a| &*a.title)),
            set(["İzmir"]),
            "{q}"
        );
        assert_eq!(
            set(found.tracks.iter().map(|t| &*t.title)),
            set(["İzmir"]),
            "{q}"
        );
    }
    let query = crate::catalogue_suggest::parse_suggest_query("q=İzmir").unwrap();
    let suggested = crate::catalogue_suggest::suggest_mirror(&tx, &query)
        .await
        .unwrap();
    assert_eq!(set(suggested.iter().map(|s| &*s.title)), set(["İzmir"]));
}

#[tokio::test]
async fn a_name_typed_with_separate_accents_finds_what_its_usual_form_finds() {
    let mut client = connect().await;
    let tx = client.transaction().await.unwrap();
    seed(
        &tx,
        &[
            ("Cafe\u{301}zz", 0),
            ("Cafézz", 0),
            ("Déjàzz", 0),
            ("ポケモンzz", 0),
            ("İzzmir", 0),
        ],
    )
    .await;
    // Fuzzy matching off, so only what a query spells can be found.
    tx.batch_execute("SET LOCAL pg_trgm.similarity_threshold = 1")
        .await
        .unwrap();

    let mut wrong = Vec::new();
    let cafes = ["Cafézz", "Cafe\u{301}zz"];
    for (typed, names) in [
        ("Déjàzz", &["Déjàzz"][..]),
        ("De\u{301}ja\u{300}zz", &["Déjàzz"]),
        (cafes[0], &cafes),
        (cafes[1], &cafes),
        ("ポケモンzz", &["ポケモンzz"]),
        ("ホ\u{309a}ケモンzz", &["ポケモンzz"]),
        ("I\u{307}zzmir", &["İzzmir"]),
    ] {
        let expected = set(names.iter().copied());
        let found = search(&tx, typed).await;
        assert_eq!(found.artists.len(), names.len(), "{typed}");
        assert_eq!(found.albums.len(), names.len(), "{typed}");
        assert_eq!(found.tracks.len(), names.len(), "{typed}");
        let suggest = crate::catalogue_suggest::parse_suggest_query(&format!("q={typed}")).unwrap();
        let suggested = crate::catalogue_suggest::suggest_mirror(&tx, &suggest)
            .await
            .unwrap();
        let tagged = search(&tx, &format!("artist:{typed}")).await;
        for (place, titles) in [
            ("artists", set(found.artists.iter().map(|a| &*a.name))),
            ("albums", set(found.albums.iter().map(|a| &*a.title))),
            ("songs", set(found.tracks.iter().map(|t| &*t.title))),
            ("suggest", set(suggested.iter().map(|s| &*s.title))),
            ("artist:", set(tagged.tracks.iter().map(|t| &*t.title))),
        ] {
            if titles != expected {
                wrong.push(format!("{typed:?} in {place}: {titles:?}"));
            }
        }
    }
    assert_eq!(wrong, Vec::<String>::new());
}

#[tokio::test]
async fn an_exact_alternate_prefix_beats_a_fuzzy_artist_at_limit_one() {
    let mut client = connect().await;
    let tx = client.transaction().await.unwrap();
    let name = "H\u{331}adera";
    seed(&tx, &[(name, 0), ("Hadera", 0)]).await;
    let query = parse_search_query("q=h%CC%B1adera&type=artist&limit=1").unwrap();
    let found = search_mirror(&tx, &query, None).await.unwrap();
    assert_eq!(found.artists.len(), 1);
    assert_eq!(found.artists[0].name, name);
}

#[tokio::test]
async fn three_letter_word_starts_count_letters_before_like_expansion() {
    let mut client = connect().await;
    let tx = client.transaction().await.unwrap();
    let name = "Ζζ Λοΐζος τοῦ φῶς baẖ";
    seed(&tx, &[(name, 0), ("Ζζ Λοίζος του φως bah", 0)]).await;
    for q in ["λοΐ", "λοι\u{308}\u{301}", "τοῦ", "φῶς", "baẖ", "-λοΐ"] {
        let found = search(&tx, q).await;
        assert_eq!(
            set(found.artists.iter().map(|a| &*a.name)),
            set([name]),
            "{q}"
        );
    }
}

#[tokio::test]
async fn greek_prefix_keeps_the_iota_subscript() {
    let mut client = connect().await;
    let tx = client.transaction().await.unwrap();
    let name = "Τῼ\u{342} ΘΕῼ\u{342}";
    seed(&tx, &[(name, 0)]).await;
    for q in ["τῳ\u{342}", "τῷ"] {
        let found = search(&tx, q).await;
        assert_eq!(set(found.artists.iter().map(|a| &*a.name)), set([name]));
        assert_eq!(set(found.albums.iter().map(|a| &*a.title)), set([name]));
        assert_eq!(set(found.tracks.iter().map(|t| &*t.title)), set([name]));
    }
}

#[tokio::test]
async fn lowercase_accents_match_titles_that_only_compose_in_lowercase() {
    let mut client = connect().await;
    let tx = client.transaction().await.unwrap();
    let names = ["H\u{331}adera", "ẖadera"];
    seed(&tx, &[(names[0], 0), (names[1], 0), ("Hadera", 0)]).await;
    let expected = set(names);

    for q in ["h\u{331}adera", "ẖadera"] {
        let found = search(&tx, q).await;
        assert_eq!(set(found.albums.iter().map(|a| &*a.title)), expected);
        assert_eq!(set(found.tracks.iter().map(|t| &*t.title)), expected);
        let tagged = search(&tx, &format!("artist:{q}")).await;
        assert_eq!(set(tagged.tracks.iter().map(|t| &*t.title)), expected);
        let query = crate::catalogue_suggest::parse_suggest_query(&format!("q={q}")).unwrap();
        let suggested = crate::catalogue_suggest::suggest_mirror(&tx, &query)
            .await
            .unwrap();
        assert_eq!(set(suggested.iter().map(|s| &*s.title)), expected);
    }
}

#[tokio::test]
async fn punctuation_matches_its_own_spellings_and_no_other_character() {
    let mut client = connect().await;
    let tx = client.transaction().await.unwrap();
    let names = [
        "Qqqqa-b",
        "Qqqqa‐b",
        "Qqqqaxb",
        "Qqqqn’t",
        "Qqqqnxt",
        "Qqqqc!d",
        "Qqqqc！d",
        "Qqqqcxd",
    ];
    seed(&tx, &names.map(|name| (name, 0))).await;
    // Fuzzy matching off, so only what a query spells can be found.
    tx.batch_execute("SET LOCAL pg_trgm.similarity_threshold = 1")
        .await
        .unwrap();

    for (typed, spellings) in [
        ("qqqqa-b", &["Qqqqa-b", "Qqqqa‐b"][..]),
        ("qqqqn't", &["Qqqqn’t"]),
        ("qqqqc!d", &["Qqqqc!d", "Qqqqc！d"]),
        ("qqqqc！d", &["Qqqqc!d", "Qqqqc！d"]),
    ] {
        let expected = set(spellings.iter().copied());
        let found = search(&tx, typed).await;
        assert_eq!(
            set(found.artists.iter().map(|a| &*a.name)),
            expected,
            "{typed}"
        );
        assert_eq!(
            set(found.albums.iter().map(|a| &*a.title)),
            expected,
            "{typed}"
        );
        assert_eq!(
            set(found.tracks.iter().map(|t| &*t.title)),
            expected,
            "{typed}"
        );
        let suggest = crate::catalogue_suggest::parse_suggest_query(&format!("q={typed}")).unwrap();
        let suggested = crate::catalogue_suggest::suggest_mirror(&tx, &suggest)
            .await
            .unwrap();
        assert_eq!(
            set(suggested.iter().map(|s| &*s.title)),
            expected,
            "suggest {typed}"
        );
        for tag in ["artist", "album", "track"] {
            let q = format!("{tag}:{typed}");
            let found = search(&tx, &q).await;
            let titles = (found.albums.iter().map(|a| &*a.title))
                .chain(found.tracks.iter().map(|t| &*t.title));
            assert_eq!(set(titles), expected, "{q}");
        }
    }
    let found = search(&tx, "label:\"qqqqa-b records\"").await;
    assert_eq!(
        set(found.albums.iter().map(|a| &*a.title)),
        set(["Qqqqa-b", "Qqqqa‐b"])
    );
    tx.rollback().await.unwrap();
    // Not a test of its own: ci.yml expects exactly eight in this module.
    a_name_is_found_behind_the_mark_it_opens_with(&client.transaction().await.unwrap()).await;
}

async fn a_name_is_found_behind_the_mark_it_opens_with(tx: &Transaction<'_>) {
    let names = [
        "#ZZSELFIE",
        "#İzzmir",
        "“Zzheroes”",
        "$zzuicide$",
        "!!!",
        "%_zz",
        "Zzking Tune",
        "“Zzking”",
    ];
    seed(tx, &names.map(|name| (name, 0))).await;
    // An album of one release, which the search view leaves out.
    seed_group(tx, "¿Zzlone?", 1).await;
    // Fuzzy matching off, so only what a query spells can be found.
    tx.batch_execute("SET LOCAL pg_trgm.similarity_threshold = 1")
        .await
        .unwrap();

    let mut wrong = Vec::new();
    for (typed, want) in [
        ("#ZZSELFIE", &["#ZZSELFIE"][..]),
        ("#İzzmir", &["#İzzmir"]),
        ("İzzmir", &["#İzzmir"]),
        ("zzselfie", &["#ZZSELFIE"]),
        ("zzself", &["#ZZSELFIE"]),
        ("$zzselfie", &[]),
        ("“Zzheroes”", &["“Zzheroes”"]),
        ("\"zzheroes\"", &["“Zzheroes”"]),
        ("zzheroes", &["“Zzheroes”"]),
        ("$zzuicide$", &["$zzuicide$"]),
        ("zzuicide$", &["$zzuicide$"]),
        ("zzuicide!", &[]),
        ("!!!", &["!!!"]),
        ("!!", &["!!!"]),
        ("!?", &[]),
        ("%_", &["%_zz"]),
        // The whole name ranks above a longer one, as it does without marks.
        ("zzking", &["“Zzking”", "Zzking Tune"]),
    ] {
        let raw = url::form_urlencoded::Serializer::new(String::new())
            .append_pair("q", typed)
            .finish();
        let found = search(tx, typed).await;
        let suggest = crate::catalogue_suggest::parse_suggest_query(&raw).unwrap();
        let suggested = crate::catalogue_suggest::suggest_mirror(tx, &suggest)
            .await
            .unwrap();
        let suggested = |kind| {
            (suggested.iter())
                .filter(|s| s.kind == kind)
                .map(|s| s.title.clone())
                .collect::<Vec<_>>()
        };
        use crate::catalogue_suggest::Kind;
        for (place, titles) in [
            (
                "artists",
                found.artists.into_iter().map(|a| a.name).collect(),
            ),
            (
                "albums",
                found.albums.into_iter().map(|a| a.title).collect(),
            ),
            ("songs", found.tracks.into_iter().map(|t| t.title).collect()),
            ("suggested artists", suggested(Kind::Artist)),
            ("suggested albums", suggested(Kind::Album)),
            ("suggested songs", suggested(Kind::Track)),
        ] {
            let titles: Vec<String> = titles;
            // Artists also match by their letters alone, whatever the marks.
            let letters = want.is_empty() && place == "artists";
            if titles != want && !letters {
                wrong.push(format!("{typed} in {place}: {titles:?}"));
            }
        }
    }
    let lone = search(tx, "zzlone").await;
    if !lone.albums.iter().any(|a| a.title == "¿Zzlone?") {
        wrong.push(format!("zzlone: {:?}", lone.albums));
    }

    // An edition that prints the name without its marks is still the same song, listed once.
    before_titles(tx).await;
    tx.batch_execute(crate::catalogue::checkpoints::CONFIRMED)
        .await
        .unwrap();
    tx.batch_execute(&format!(
        "{TITLES};
         UPDATE public.mb_track t SET title = 'Zzheroes' FROM public.mb_release r
           WHERE r.mbid = t.release_mbid AND r.title = '“Zzheroes”';
         {EDITION_INDEX}"
    ))
    .await
    .unwrap();
    let songs = search(tx, "zzheroes").await.tracks.len();
    let suggest = crate::catalogue_suggest::parse_suggest_query("q=zzheroes").unwrap();
    let suggested = crate::catalogue_suggest::suggest_mirror(tx, &suggest)
        .await
        .unwrap();
    let kind = crate::catalogue_suggest::Kind::Track;
    let suggested = suggested.iter().filter(|s| s.kind == kind).count();
    if (songs, suggested) != (1, 1) {
        wrong.push(format!(
            "with editions: {songs} songs, {suggested} suggested"
        ));
    }
    assert_eq!(wrong, Vec::<String>::new());
}

#[tokio::test]
async fn a_quoted_single_release_album_and_marked_display_alias_are_found() {
    use crate::catalogue_suggest::{parse_suggest_query, suggest_mirror, Kind};
    let mut client = connect().await;
    let tx = client.transaction().await.unwrap();
    // 100 longer single-release titles sort before the closing quote (` ` < `”`).
    seed_group(&tx, "“Zzheroes”", 1).await;
    for n in 1..=100 {
        seed_group(&tx, &format!("“Zzheroes Live {n}”"), 1).await;
    }
    // A five-release symbol-only recording whose display alias opens with a mark.
    seed(&tx, &[("!!*", 0)]).await;
    tx.execute(
        "INSERT INTO public.mb_recording_display_title (recording_mbid, title)
         SELECT mbid, '#Zzalias' FROM public.mb_recording WHERE title = '!!*'",
        &[],
    )
    .await
    .unwrap();
    tx.batch_execute("SET LOCAL pg_trgm.similarity_threshold = 1")
        .await
        .unwrap();

    let suggested = async |typed: &str, kind: Kind| {
        let raw = url::form_urlencoded::Serializer::new(String::new())
            .append_pair("q", typed)
            .finish();
        let query = parse_suggest_query(&raw).unwrap();
        suggest_mirror(&tx, &query)
            .await
            .unwrap()
            .into_iter()
            .filter(|s| s.kind == kind)
            .map(|s| s.title)
            .collect::<Vec<_>>()
    };
    let mut wrong = Vec::new();
    for typed in ["“Zzheroes”", "\"Zzheroes\""] {
        let albums: Vec<_> = search(&tx, typed)
            .await
            .albums
            .into_iter()
            .map(|a| a.title)
            .collect();
        if albums != ["“Zzheroes”"] {
            wrong.push(format!("{typed} albums: {albums:?}"));
        }
        let sug = suggested(typed, Kind::Album).await;
        if sug != ["“Zzheroes”"] {
            wrong.push(format!("{typed} suggested albums: {sug:?}"));
        }
    }
    for (typed, want) in [
        ("!!*", &["#Zzalias"][..]),
        ("#Zzalias", &["#Zzalias"]),
        ("zzalias", &["#Zzalias"]),
        ("$zzalias", &[]),
    ] {
        let tracks: Vec<_> = search(&tx, typed)
            .await
            .tracks
            .into_iter()
            .map(|t| t.title)
            .collect();
        if tracks != want {
            wrong.push(format!("{typed} songs: {tracks:?}"));
        }
        let sug = suggested(typed, Kind::Track).await;
        if sug != want {
            wrong.push(format!("{typed} suggested songs: {sug:?}"));
        }
    }
    // An edition printing the alias without its mark still lists the song once.
    before_titles(&tx).await;
    tx.batch_execute(crate::catalogue::checkpoints::CONFIRMED)
        .await
        .unwrap();
    tx.batch_execute(&format!(
        "{TITLES};
         UPDATE public.mb_track t SET title = 'Zzalias' FROM public.mb_release r
           WHERE r.mbid = t.release_mbid AND r.title = '!!*';
         {EDITION_INDEX}"
    ))
    .await
    .unwrap();
    let songs = search(&tx, "zzalias").await.tracks.len();
    let sug = suggested("zzalias", Kind::Track).await.len();
    if (songs, sug) != (1, 1) {
        wrong.push(format!(
            "alias with edition: {songs} songs, {sug} suggested"
        ));
    }
    assert_eq!(wrong, Vec::<String>::new());
}

#[tokio::test]
async fn a_whole_single_release_album_beats_a_hundred_earlier_sorting_neighbors() {
    use crate::catalogue_suggest::{parse_suggest_query, suggest_mirror, Kind};
    let mut client = connect().await;
    let tx = client.transaction().await.unwrap();
    // ASCII `-` sorts before U+2010 and ` ` sorts before `”` under C ordering.
    seed_group(&tx, "#Zzanti\u{2010}hero", 1).await;
    for n in 1..=100 {
        seed_group(&tx, &format!("#Zzanti-hero Live {n}"), 1).await;
    }
    seed_group(&tx, "“Zzrare”", 1).await;
    for n in 1..=100 {
        seed_group(&tx, &format!("“Zzrare Live {n}”"), 1).await;
    }
    for (whole, prefix) in [
        ("“Zzellip…”", "“Zzellip Live "),
        ("“Zzdots...”", "“Zzdots Live "),
        ("“Zzhyph...”", "“Zzhyph-Live "),
        ("“Zzbang?!”", "“Zzbang Live "),
        ("“Zzspace ”", "“Zzspace Live "),
    ] {
        seed_group(&tx, whole, 1).await;
        for n in 1..=100 {
            seed_group(&tx, &format!("{prefix}{n}”"), 1).await;
        }
    }
    seed_group(&tx, "“Zzwide\u{2010}hero...”", 1).await;
    for opener in ['"', '\'', '#', '('] {
        for n in 1..=99 {
            seed_group(&tx, &format!("{opener}Zzwide-hero {n}"), 1).await;
        }
    }
    seed_group(&tx, "“Zzsolo”", 1).await;
    seed_group(&tx, "“Zzsolo Live 1”", 1).await;
    // More than 256 distinct non-whole prefixes (both emoji and pure ASCII pairs).
    seed_group(&tx, "“Zzemoji”", 1).await;
    seed_group(&tx, "“Zzexcl”", 1).await;
    tx.batch_execute(
        "INSERT INTO public.mb_artist (mbid, name)
           SELECT md5('emo' || n)::uuid, '“Zzemoji ' || chr(127744 + n) || ' Live”'
             FROM generate_series(1, 257) n
           UNION ALL
           SELECT md5('exc' || n)::uuid,
                  '“Zzexcl' || substr('!\"#$%&''()*+,-./:;', 1 + (n - 1) / 17, 1)
                            || substr('!\"#$%&''()*+,-./:;', 1 + (n - 1) % 17, 1) || 'Live”'
             FROM generate_series(1, 257) n;
         INSERT INTO public.mb_release_group (mbid, name, artist_mbid)
           SELECT md5('emo' || n)::uuid, '“Zzemoji ' || chr(127744 + n) || ' Live”', md5('emo' || n)::uuid
             FROM generate_series(1, 257) n
           UNION ALL
           SELECT md5('exc' || n)::uuid,
                  '“Zzexcl' || substr('!\"#$%&''()*+,-./:;', 1 + (n - 1) / 17, 1)
                            || substr('!\"#$%&''()*+,-./:;', 1 + (n - 1) % 17, 1) || 'Live”',
                  md5('exc' || n)::uuid
             FROM generate_series(1, 257) n;
         INSERT INTO public.mb_release (mbid, artist_mbid, title, year, release_group_mbid)
           SELECT md5('emo' || n)::uuid, md5('emo' || n)::uuid,
                  '“Zzemoji ' || chr(127744 + n) || ' Live”', 2020, md5('emo' || n)::uuid
             FROM generate_series(1, 257) n
           UNION ALL
           SELECT md5('exc' || n)::uuid, md5('exc' || n)::uuid,
                  '“Zzexcl' || substr('!\"#$%&''()*+,-./:;', 1 + (n - 1) / 17, 1)
                            || substr('!\"#$%&''()*+,-./:;', 1 + (n - 1) % 17, 1) || 'Live”',
                  2020, md5('exc' || n)::uuid
             FROM generate_series(1, 257) n;
         SELECT public.mb_refresh_search();
         SET LOCAL pg_trgm.similarity_threshold = 1;",
    )
    .await
    .unwrap();

    let suggested = async |typed: &str| {
        let raw = url::form_urlencoded::Serializer::new(String::new())
            .append_pair("q", typed)
            .finish();
        let query = parse_suggest_query(&raw).unwrap();
        suggest_mirror(&tx, &query)
            .await
            .unwrap()
            .into_iter()
            .filter(|s| s.kind == Kind::Album)
            .map(|s| s.title)
            .collect::<Vec<_>>()
    };
    let mut wrong = Vec::new();
    for (typed, want) in [
        ("#Zzanti\u{2010}hero", "#Zzanti\u{2010}hero"),
        ("#Zzanti-hero", "#Zzanti\u{2010}hero"),
        ("Zzrare", "“Zzrare”"),
        ("“Zzrare”", "“Zzrare”"),
        ("Zzellip", "“Zzellip…”"),
        ("Zzdots", "“Zzdots...”"),
        ("Zzhyph", "“Zzhyph...”"),
        ("Zzbang", "“Zzbang?!”"),
        ("Zzspace", "“Zzspace ”"),
        ("Zzwide-hero", "“Zzwide\u{2010}hero...”"),
        ("Zzemoji", "“Zzemoji”"),
        ("Zzexcl", "“Zzexcl”"),
    ] {
        let albums: Vec<_> = search(&tx, typed)
            .await
            .albums
            .into_iter()
            .map(|a| a.title)
            .collect();
        if albums.first().map(String::as_str) != Some(want) {
            wrong.push(format!("{typed} albums: {albums:?}"));
        }
        let sug = suggested(typed).await;
        if sug.first().map(String::as_str) != Some(want) {
            wrong.push(format!("{typed} suggested albums: {sug:?}"));
        }
    }
    // Under 100 neighbors both unpunctuated arms match `“Zzsolo”`; UNION lists it once.
    let solo_albums = search(&tx, "Zzsolo")
        .await
        .albums
        .into_iter()
        .filter(|a| a.title == "“Zzsolo”")
        .count();
    let solo_sug = suggested("Zzsolo")
        .await
        .into_iter()
        .filter(|t| t == "“Zzsolo”")
        .count();
    if (solo_albums, solo_sug) != (1, 1) {
        wrong.push(format!(
            "Zzsolo count: {solo_albums} albums, {solo_sug} suggested"
        ));
    }
    assert_eq!(wrong, Vec::<String>::new());
}

#[tokio::test]
async fn a_matching_edition_beats_an_opened_recording_whose_canonical_prints_elsewhere() {
    use crate::catalogue_suggest::{parse_suggest_query, suggest_mirror, Kind};
    let mut client = connect().await;
    let tx = client.transaction().await.unwrap();
    before_titles(&tx).await;
    tx.batch_execute(crate::catalogue::checkpoints::CONFIRMED)
        .await
        .unwrap();
    tx.batch_execute(&format!(
        "{TITLES};
         INSERT INTO public.mb_artist (mbid, name) VALUES (md5('sig-a')::uuid, 'Sig Artist');
         INSERT INTO public.mb_release_group (mbid, name, artist_mbid)
           VALUES (md5('sig-g')::uuid, 'Sig Group', md5('sig-a')::uuid);
         INSERT INTO public.mb_release (mbid, artist_mbid, title, year, release_group_mbid)
           SELECT md5('sig-r' || n)::uuid, md5('sig-a')::uuid, 'Sig Group', 2020, md5('sig-g')::uuid
           FROM generate_series(1, 5) n;
         INSERT INTO public.mb_recording (mbid, release_mbid, title)
           VALUES (md5('sig-t')::uuid, md5('sig-r1')::uuid, '#Zzsignal');
         INSERT INTO public.mb_track (release_mbid, recording_mbid, medium_no, track_no)
           SELECT md5('sig-r' || n)::uuid, md5('sig-t')::uuid, 1, 1 FROM generate_series(1, 5) n;
         SELECT public.mb_refresh_search();
         {EDITION_INDEX}"
    ))
    .await
    .unwrap();
    let rel1: String = tx
        .query_one(
            "SELECT release_mbid::text FROM public.mb_search_track WHERE title = '#Zzsignal'",
            &[],
        )
        .await
        .unwrap()
        .get(0);
    let rel2: String = tx
        .query_one(
            "SELECT mbid::text FROM public.mb_release
               WHERE release_group_mbid = md5('sig-g')::uuid AND mbid <> $1::text::uuid
               ORDER BY mbid LIMIT 1",
            &[&rel1],
        )
        .await
        .unwrap()
        .get(0);
    tx.execute(
        "UPDATE public.mb_track SET title = CASE release_mbid WHEN $1::text::uuid THEN 'Different Name'
                                                              WHEN $2::text::uuid THEN 'Zzsignal' END
           WHERE release_mbid IN ($1::text::uuid, $2::text::uuid)",
        &[&rel1, &rel2],
    )
    .await
    .unwrap();
    let suggested = async |typed: &str| {
        let raw = url::form_urlencoded::Serializer::new(String::new())
            .append_pair("q", typed)
            .finish();
        let query = parse_suggest_query(&raw).unwrap();
        suggest_mirror(&tx, &query)
            .await
            .unwrap()
            .into_iter()
            .filter(|s| s.kind == Kind::Track)
            .collect::<Vec<_>>()
    };
    let art = |release: &str| Some(format!("/v1/releases/{release}/art"));

    let found = search(&tx, "Zzsignal").await.tracks;
    assert_eq!(found.len(), 1);
    assert_eq!(found[0].title, "Zzsignal");
    assert_eq!(found[0].release_mbid.as_deref(), Some(rel2.as_str()));
    assert_eq!(found[0].position, Some((1, 1)));
    let sug = suggested("Zzsignal").await;
    assert_eq!(sug.len(), 1);
    assert_eq!(sug[0].title, "Zzsignal");
    assert_eq!(sug[0].art_url, art(&rel2));

    let found = search(&tx, "#Zzsignal").await.tracks;
    assert_eq!(found.len(), 1);
    assert_eq!(found[0].title, "Zzsignal");
    assert_eq!(found[0].release_mbid.as_deref(), Some(rel2.as_str()));
    assert_eq!(found[0].position, Some((1, 1)));
    let sug = suggested("#Zzsignal").await;
    assert_eq!(sug.len(), 1);
    assert_eq!(sug[0].title, "Zzsignal");
    assert_eq!(sug[0].art_url, art(&rel2));

    // Unequal scores (`Radio Edit` / `Live`) still win while canonical prints `Different Name`.
    for edition in ["Zzsignal (Radio Edit)", "Zzsignal Live"] {
        tx.execute(
            "UPDATE public.mb_track SET title = $1 WHERE release_mbid = $2::text::uuid",
            &[&edition, &rel2],
        )
        .await
        .unwrap();
        for typed in ["Zzsignal", "#Zzsignal"] {
            let found = search(&tx, typed).await.tracks;
            assert_eq!(found.len(), 1, "{edition} / {typed}");
            assert_eq!(found[0].title, edition);
            assert_eq!(found[0].release_mbid.as_deref(), Some(rel2.as_str()));
            assert_eq!(found[0].position, Some((1, 1)));
            let sug = suggested(typed).await;
            assert_eq!(sug.len(), 1, "{edition} / {typed}");
            assert_eq!(sug[0].title, edition);
            assert_eq!(sug[0].art_url, art(&rel2));
        }
    }

    // When the canonical release prints `#Zzsignal`, it beats the lower-scoring edition.
    tx.execute(
        "UPDATE public.mb_track SET title = CASE release_mbid WHEN $1::text::uuid THEN NULL
                                                              WHEN $2::text::uuid THEN 'Zzsignal (Radio Edit)' END
           WHERE release_mbid IN ($1::text::uuid, $2::text::uuid)",
        &[&rel1, &rel2],
    )
    .await
    .unwrap();
    let found = search(&tx, "Zzsignal").await.tracks;
    assert_eq!(found.len(), 1);
    assert_eq!(found[0].title, "#Zzsignal");
    assert_eq!(found[0].release_mbid.as_deref(), Some(rel1.as_str()));
    assert_eq!(found[0].position, None);
    let sug = suggested("Zzsignal").await;
    assert_eq!(sug.len(), 1);
    assert_eq!(sug[0].title, "#Zzsignal");
    assert_eq!(sug[0].art_url, art(&rel1));

    // Equal-score tie with canonical printing `#Zzsignal`: unmarked picks edition, marked picks canonical.
    tx.execute(
        "UPDATE public.mb_track SET title = 'Zzsignal' WHERE release_mbid = $1::text::uuid",
        &[&rel2],
    )
    .await
    .unwrap();
    let found = search(&tx, "Zzsignal").await.tracks;
    assert_eq!(found.len(), 1);
    assert_eq!(found[0].title, "Zzsignal");
    assert_eq!(found[0].release_mbid.as_deref(), Some(rel2.as_str()));
    assert_eq!(found[0].position, Some((1, 1)));
    let sug = suggested("Zzsignal").await;
    assert_eq!(sug.len(), 1);
    assert_eq!(sug[0].title, "Zzsignal");
    assert_eq!(sug[0].art_url, art(&rel2));

    let found = search(&tx, "#Zzsignal").await.tracks;
    assert_eq!(found.len(), 1);
    assert_eq!(found[0].title, "#Zzsignal");
    assert_eq!(found[0].release_mbid.as_deref(), Some(rel1.as_str()));
    assert_eq!(found[0].position, None);
    let sug = suggested("#Zzsignal").await;
    assert_eq!(sug.len(), 1);
    assert_eq!(sug[0].title, "#Zzsignal");
    assert_eq!(sug[0].art_url, art(&rel1));

    // Only the edition carries the searched words.
    tx.batch_execute("SAVEPOINT marked_edition").await.unwrap();
    tx.execute(
        "UPDATE public.mb_recording SET title = 'Different Name' WHERE mbid = md5('sig-t')::uuid",
        &[],
    )
    .await
    .unwrap();
    tx.execute(
        "UPDATE public.mb_track SET title = '#Zzsignal' WHERE release_mbid = $1::text::uuid",
        &[&rel2],
    )
    .await
    .unwrap();
    tx.batch_execute("SELECT public.mb_refresh_search()")
        .await
        .unwrap();
    for typed in ["Zzsignal", "#Zzsignal"] {
        let found = search(&tx, typed).await.tracks;
        let sug = suggested(typed).await;
        assert_eq!((found.len(), sug.len()), (1, 1), "{typed}");
        assert_eq!(found[0].title, "#Zzsignal");
        assert_eq!(found[0].release_mbid.as_deref(), Some(rel2.as_str()));
        assert_eq!(found[0].position, Some((1, 1)));
        assert_eq!(sug[0].title, "#Zzsignal");
        assert_eq!(sug[0].art_url, art(&rel2));
    }

    tx.batch_execute("ROLLBACK TO SAVEPOINT marked_edition")
        .await
        .unwrap();

    // Display-alias recording `!!*` (`#Zzals`) with unrelated canonical title still picks the edition.
    tx.batch_execute(
        "INSERT INTO public.mb_artist (mbid, name) VALUES (md5('als-a')::uuid, 'Als Artist');
         INSERT INTO public.mb_release_group (mbid, name, artist_mbid)
           VALUES (md5('als-g')::uuid, 'Als Group', md5('als-a')::uuid);
         INSERT INTO public.mb_release (mbid, artist_mbid, title, year, release_group_mbid)
           SELECT md5('als-r' || n)::uuid, md5('als-a')::uuid, 'Als Group', 2020, md5('als-g')::uuid
           FROM generate_series(1, 5) n;
         INSERT INTO public.mb_recording (mbid, release_mbid, title)
           VALUES (md5('als-t')::uuid, md5('als-r1')::uuid, '!!*');
         INSERT INTO public.mb_track (release_mbid, recording_mbid, medium_no, track_no)
           SELECT md5('als-r' || n)::uuid, md5('als-t')::uuid, 1, 1 FROM generate_series(1, 5) n;
         INSERT INTO public.mb_recording_display_title (recording_mbid, title)
           VALUES (md5('als-t')::uuid, '#Zzals');
         SELECT public.mb_refresh_search();",
    )
    .await
    .unwrap();
    let a1: String = tx
        .query_one(
            "SELECT release_mbid::text FROM public.mb_search_track WHERE mbid = md5('als-t')::uuid",
            &[],
        )
        .await
        .unwrap()
        .get(0);
    let a2: String = tx
        .query_one(
            "SELECT mbid::text FROM public.mb_release
               WHERE release_group_mbid = md5('als-g')::uuid AND mbid <> $1::text::uuid
               ORDER BY mbid LIMIT 1",
            &[&a1],
        )
        .await
        .unwrap()
        .get(0);
    tx.execute(
        "UPDATE public.mb_track SET title = CASE release_mbid WHEN $1::text::uuid THEN 'Different Name'
                                                              WHEN $2::text::uuid THEN 'Zzals (Radio Edit)' END
           WHERE release_mbid IN ($1::text::uuid, $2::text::uuid)",
        &[&a1, &a2],
    )
    .await
    .unwrap();
    let found = search(&tx, "Zzals").await.tracks;
    assert_eq!(found.len(), 1);
    assert_eq!(found[0].title, "Zzals (Radio Edit)");
    assert_eq!(found[0].release_mbid.as_deref(), Some(a2.as_str()));
    assert_eq!(found[0].position, Some((1, 1)));
    let sug = suggested("Zzals").await;
    assert_eq!(sug.len(), 1);
    assert_eq!(sug[0].title, "Zzals (Radio Edit)");
    assert_eq!(sug[0].art_url, art(&a2));

    // Display-alias cutoff: 7 competing editions keep the radio edit 8th; 8 push it out without Different Name.
    tx.batch_execute("SAVEPOINT sp_als").await.unwrap();
    for n in 1..=7 {
        seed_editions(&tx, &format!("Zzals {n}"), 2020, 5, 1).await;
    }
    tx.batch_execute("SELECT public.mb_refresh_search()")
        .await
        .unwrap();
    let sug = suggested("Zzals").await;
    let titles: Vec<_> = sug.iter().map(|s| s.title.as_str()).collect();
    assert_eq!(
        titles,
        [
            "Zzals 1",
            "Zzals 2",
            "Zzals 3",
            "Zzals 4",
            "Zzals 5",
            "Zzals 6",
            "Zzals 7",
            "Zzals (Radio Edit)"
        ]
    );
    assert_eq!(sug[7].art_url, art(&a2));

    seed_editions(&tx, "Zzals 8", 2020, 5, 1).await;
    tx.batch_execute("SELECT public.mb_refresh_search()")
        .await
        .unwrap();
    let sug = suggested("Zzals").await;
    let titles: Vec<_> = sug.iter().map(|s| s.title.as_str()).collect();
    assert_eq!(
        titles,
        ["Zzals 1", "Zzals 2", "Zzals 3", "Zzals 4", "Zzals 5", "Zzals 6", "Zzals 7", "Zzals 8"]
    );
    let found = search(&tx, "Zzals").await.tracks;
    assert!(!found.iter().any(|t| t.title == "Different Name"));
    assert!(found.iter().any(|t| t.title == "Zzals (Radio Edit)"
        && t.release_mbid.as_deref() == Some(a2.as_str())
        && t.position == Some((1, 1))));
    tx.batch_execute("ROLLBACK TO SAVEPOINT sp_als")
        .await
        .unwrap();

    // Reset #Zzsignal: canonical prints Different Name, second release prints Zzsignal (Radio Edit).
    tx.execute(
        "UPDATE public.mb_track SET title = CASE release_mbid WHEN $1::text::uuid THEN 'Different Name'
                                                              WHEN $2::text::uuid THEN 'Zzsignal (Radio Edit)' END
           WHERE release_mbid IN ($1::text::uuid, $2::text::uuid)",
        &[&rel1, &rel2],
    )
    .await
    .unwrap();

    // Suggest cutoff: 7 competitors keep radio edit 8th; 8 and 9 return Zzsignal 1..8 (no Different Name).
    tx.batch_execute("SAVEPOINT sp_sig_ed").await.unwrap();
    for n in 1..=7 {
        seed_editions(&tx, &format!("Zzsignal {n}"), 2020, 5, 1).await;
    }
    tx.batch_execute("SELECT public.mb_refresh_search()")
        .await
        .unwrap();
    for typed in ["Zzsignal", "#Zzsignal"] {
        let sug = suggested(typed).await;
        let titles: Vec<_> = sug.iter().map(|s| s.title.as_str()).collect();
        assert_eq!(
            titles,
            [
                "Zzsignal 1",
                "Zzsignal 2",
                "Zzsignal 3",
                "Zzsignal 4",
                "Zzsignal 5",
                "Zzsignal 6",
                "Zzsignal 7",
                "Zzsignal (Radio Edit)"
            ],
            "{typed}"
        );
        assert_eq!(sug[7].art_url, art(&rel2), "{typed}");
    }

    seed_editions(&tx, "Zzsignal 8", 2020, 5, 1).await;
    tx.batch_execute("SELECT public.mb_refresh_search()")
        .await
        .unwrap();
    for typed in ["Zzsignal", "#Zzsignal"] {
        let sug = suggested(typed).await;
        let titles: Vec<_> = sug.iter().map(|s| s.title.as_str()).collect();
        assert_eq!(
            titles,
            [
                "Zzsignal 1",
                "Zzsignal 2",
                "Zzsignal 3",
                "Zzsignal 4",
                "Zzsignal 5",
                "Zzsignal 6",
                "Zzsignal 7",
                "Zzsignal 8"
            ],
            "{typed}"
        );
    }
    let found = search(&tx, "Zzsignal").await.tracks;
    assert_eq!(found.len(), 9);
    assert!(!found.iter().any(|t| t.title == "Different Name"));
    assert!(found.iter().any(|t| t.title == "Zzsignal (Radio Edit)"
        && t.release_mbid.as_deref() == Some(rel2.as_str())
        && t.position == Some((1, 1))));

    seed_editions(&tx, "Zzsignal 9", 2020, 5, 1).await;
    tx.batch_execute("SELECT public.mb_refresh_search()")
        .await
        .unwrap();
    let sug = suggested("Zzsignal").await;
    let titles: Vec<_> = sug.iter().map(|s| s.title.as_str()).collect();
    assert_eq!(
        titles,
        [
            "Zzsignal 1",
            "Zzsignal 2",
            "Zzsignal 3",
            "Zzsignal 4",
            "Zzsignal 5",
            "Zzsignal 6",
            "Zzsignal 7",
            "Zzsignal 8"
        ]
    );

    // Cleared canonical print (#Zzsignal) still appears first even behind 9 competing editions.
    tx.execute(
        "UPDATE public.mb_track SET title = NULL WHERE release_mbid = $1::text::uuid",
        &[&rel1],
    )
    .await
    .unwrap();
    let sug = suggested("Zzsignal").await;
    assert_eq!(sug.len(), 8);
    assert_eq!(sug[0].title, "#Zzsignal");
    assert_eq!(sug[0].art_url, art(&rel1));
    tx.batch_execute("ROLLBACK TO SAVEPOINT sp_sig_ed")
        .await
        .unwrap();

    // Full search scored cutoff: 10 higher-pop direct tracks leave no Different Name.
    tx.batch_execute("SAVEPOINT sp_sig_scored").await.unwrap();
    for n in 1..=10 {
        seed_group(&tx, &format!("Zzsignal {n:02}"), 30).await;
    }
    tx.batch_execute("SELECT public.mb_refresh_search()")
        .await
        .unwrap();
    let found = search(&tx, "Zzsignal").await.tracks;
    let want: Vec<_> = (1..=10).map(|n| format!("Zzsignal {n:02} Song")).collect();
    let got: Vec<_> = found.iter().map(|t| t.title.as_str()).collect();
    assert_eq!(got, want);
    tx.batch_execute("ROLLBACK TO SAVEPOINT sp_sig_scored")
        .await
        .unwrap();

    // No matching edition control: rel2 prints Other Name behind 8 competitors, leaving no Different Name.
    tx.batch_execute("SAVEPOINT sp_sig_noed").await.unwrap();
    tx.execute(
        "UPDATE public.mb_track SET title = 'Other Name' WHERE release_mbid = $1::text::uuid",
        &[&rel2],
    )
    .await
    .unwrap();
    for n in 1..=8 {
        seed_editions(&tx, &format!("Zzsignal {n}"), 2020, 5, 1).await;
    }
    tx.batch_execute("SELECT public.mb_refresh_search()")
        .await
        .unwrap();
    let want = [
        "Zzsignal 1",
        "Zzsignal 2",
        "Zzsignal 3",
        "Zzsignal 4",
        "Zzsignal 5",
        "Zzsignal 6",
        "Zzsignal 7",
        "Zzsignal 8",
    ];
    let sug = suggested("Zzsignal").await;
    let sug_titles: Vec<_> = sug.iter().map(|s| s.title.as_str()).collect();
    assert_eq!(sug_titles, want);
    let found = search(&tx, "Zzsignal").await.tracks;
    let found_titles: Vec<_> = found.iter().map(|t| t.title.as_str()).collect();
    assert_eq!(found_titles, want);
    tx.batch_execute("ROLLBACK TO SAVEPOINT sp_sig_noed")
        .await
        .unwrap();

    // Marks-only literal path: canonical printed titles are checked and editions stay eligible.
    tx.batch_execute(
        "SAVEPOINT sp_marks;
         INSERT INTO public.mb_artist (mbid, name) VALUES (md5('mrk-a')::uuid, 'Marks Artist');
         INSERT INTO public.mb_release_group (mbid, name, artist_mbid)
           VALUES (md5('mrk-g')::uuid, 'Marks Group', md5('mrk-a')::uuid);
         INSERT INTO public.mb_release (mbid, artist_mbid, title, year, release_group_mbid)
           SELECT md5('mrk-r' || n)::uuid, md5('mrk-a')::uuid, 'Marks Group', 2020, md5('mrk-g')::uuid
           FROM generate_series(1, 5) n;
         INSERT INTO public.mb_recording (mbid, release_mbid, title)
           VALUES (md5('mrk-t')::uuid, md5('mrk-r1')::uuid, '!!! Studio');
         INSERT INTO public.mb_track (release_mbid, recording_mbid, medium_no, track_no)
           SELECT md5('mrk-r' || n)::uuid, md5('mrk-t')::uuid, 1, 1 FROM generate_series(1, 5) n;
         SELECT public.mb_refresh_search();",
    )
    .await
    .unwrap();
    let m1: String = tx
        .query_one(
            "SELECT release_mbid::text FROM public.mb_search_track WHERE mbid = md5('mrk-t')::uuid",
            &[],
        )
        .await
        .unwrap()
        .get(0);
    let m2: String = tx
        .query_one(
            "SELECT mbid::text FROM public.mb_release
               WHERE release_group_mbid = md5('mrk-g')::uuid AND mbid <> $1::text::uuid
               ORDER BY mbid LIMIT 1",
            &[&m1],
        )
        .await
        .unwrap()
        .get(0);
    tx.execute(
        "UPDATE public.mb_track SET title = CASE WHEN release_mbid = $1::text::uuid THEN '!!!'
                                                ELSE 'Different Name' END
           WHERE recording_mbid = md5('mrk-t')::uuid",
        &[&m2],
    )
    .await
    .unwrap();
    let check_marks = async |case: &str, want: &str, release: &str, pos: Option<(i16, i16)>| {
        let found = search(&tx, "!!!").await.tracks;
        assert_eq!(found.len(), 1, "{case} search len");
        assert_eq!(found[0].title, want, "{case} search title");
        assert_eq!(
            found[0].release_mbid.as_deref(),
            Some(release),
            "{case} search rel"
        );
        assert_eq!(found[0].position, pos, "{case} search pos");
        let sug = suggested("!!!").await;
        assert_eq!(sug.len(), 1, "{case} sug len");
        assert_eq!(sug[0].title, want, "{case} sug title");
        assert_eq!(sug[0].art_url, art(release), "{case} sug art");
    };
    check_marks("studio rec vs exact ed", "!!!", &m2, Some((1, 1))).await;

    // Control: renaming the recording to Zzcontrol preserves the same edition match.
    tx.batch_execute(
        "UPDATE public.mb_recording SET title = 'Zzcontrol' WHERE mbid = md5('mrk-t')::uuid;
         SELECT public.mb_refresh_search();",
    )
    .await
    .unwrap();
    check_marks("zzcontrol vs exact ed", "!!!", &m2, Some((1, 1))).await;

    // Exact recording vs radio edit and longer recording vs live edit both keep the matching edition.
    for (case, rec, ed) in [
        ("exact rec vs radio edit", "!!!", "!!! (Radio Edit)"),
        ("studio rec vs live edit", "!!! Studio", "!!! Live"),
    ] {
        tx.execute(
            "UPDATE public.mb_recording SET title = $1 WHERE mbid = md5('mrk-t')::uuid",
            &[&rec],
        )
        .await
        .unwrap();
        tx.execute(
            "UPDATE public.mb_track SET title = $1 WHERE release_mbid = $2::text::uuid",
            &[&ed, &m2],
        )
        .await
        .unwrap();
        tx.batch_execute("SELECT public.mb_refresh_search()")
            .await
            .unwrap();
        check_marks(case, ed, &m2, Some((1, 1))).await;
    }

    // Display-alias marks-only matches follow the same printed-title rule.
    tx.batch_execute(
        "UPDATE public.mb_recording SET title = '???' WHERE mbid = md5('mrk-t')::uuid;
         INSERT INTO public.mb_recording_display_title (recording_mbid, title)
           VALUES (md5('mrk-t')::uuid, '!!! Studio');
         SELECT public.mb_refresh_search();",
    )
    .await
    .unwrap();
    tx.execute(
        "UPDATE public.mb_track SET title = '!!!' WHERE release_mbid = $1::text::uuid",
        &[&m2],
    )
    .await
    .unwrap();
    check_marks("alias studio vs exact ed", "!!!", &m2, Some((1, 1))).await;
    tx.execute(
        "UPDATE public.mb_recording_display_title SET title = '!!!' WHERE recording_mbid = md5('mrk-t')::uuid",
        &[],
    )
    .await
    .unwrap();
    tx.execute(
        "UPDATE public.mb_track SET title = '!!! Live' WHERE release_mbid = $1::text::uuid",
        &[&m2],
    )
    .await
    .unwrap();
    check_marks("alias exact vs live ed", "!!! Live", &m2, Some((1, 1))).await;
    tx.batch_execute(
        "DELETE FROM public.mb_recording_display_title WHERE recording_mbid = md5('mrk-t')::uuid",
    )
    .await
    .unwrap();

    // No matching edition leaves no track row in either path.
    tx.batch_execute(
        "UPDATE public.mb_recording SET title = '!!!' WHERE mbid = md5('mrk-t')::uuid;
         UPDATE public.mb_track SET title = 'Different Name' WHERE recording_mbid = md5('mrk-t')::uuid;
         SELECT public.mb_refresh_search();",
    )
    .await
    .unwrap();
    assert!(search(&tx, "!!!").await.tracks.is_empty());
    assert!(suggested("!!!").await.is_empty());

    // Canonical NULL beats a radio edit when canonical is exact, and yields to an exact edition when longer.
    tx.execute(
        "UPDATE public.mb_recording SET title = '!!! Studio' WHERE mbid = md5('mrk-t')::uuid",
        &[],
    )
    .await
    .unwrap();
    tx.execute(
        "UPDATE public.mb_track SET title = CASE release_mbid WHEN $1::text::uuid THEN NULL
                                                              WHEN $2::text::uuid THEN '!!!' END
           WHERE release_mbid IN ($1::text::uuid, $2::text::uuid)",
        &[&m1, &m2],
    )
    .await
    .unwrap();
    tx.batch_execute("SELECT public.mb_refresh_search()")
        .await
        .unwrap();
    check_marks("longer canonical vs exact ed", "!!!", &m2, Some((1, 1))).await;

    tx.execute(
        "UPDATE public.mb_recording SET title = '!!!' WHERE mbid = md5('mrk-t')::uuid",
        &[],
    )
    .await
    .unwrap();
    tx.execute(
        "UPDATE public.mb_track SET title = '!!! (Radio Edit)' WHERE release_mbid = $1::text::uuid",
        &[&m2],
    )
    .await
    .unwrap();
    tx.batch_execute("SELECT public.mb_refresh_search()")
        .await
        .unwrap();
    check_marks("exact canonical vs radio edit", "!!!", &m1, None).await;
    tx.batch_execute("ROLLBACK TO SAVEPOINT sp_marks")
        .await
        .unwrap();

    // Printed-title ranking: canonical prints are scored as displayed, not by the hidden recording title.
    tx.batch_execute(
        "SAVEPOINT sp_printed_rank;
         INSERT INTO public.mb_artist (mbid, name) VALUES (md5('pr-a')::uuid, 'Print Artist');
         INSERT INTO public.mb_release_group (mbid, name, artist_mbid)
           VALUES (md5('pr-g')::uuid, 'Print Group', md5('pr-a')::uuid);
         INSERT INTO public.mb_release (mbid, artist_mbid, title, year, release_group_mbid)
           SELECT md5('pr-r' || n)::uuid, md5('pr-a')::uuid, 'Print Group', 2020, md5('pr-g')::uuid
           FROM generate_series(1, 5) n;
         INSERT INTO public.mb_recording (mbid, release_mbid, title)
           VALUES (md5('pr-t')::uuid, md5('pr-r1')::uuid, '#Night');
         INSERT INTO public.mb_track (release_mbid, recording_mbid, medium_no, track_no)
           SELECT md5('pr-r' || n)::uuid, md5('pr-t')::uuid, 1, 1 FROM generate_series(1, 5) n;
         SELECT public.mb_refresh_search();",
    )
    .await
    .unwrap();
    let n1: String = tx
        .query_one(
            "SELECT release_mbid::text FROM public.mb_search_track WHERE mbid = md5('pr-t')::uuid",
            &[],
        )
        .await
        .unwrap()
        .get(0);
    let n2: String = tx
        .query_one(
            "SELECT mbid::text FROM public.mb_release
               WHERE release_group_mbid = md5('pr-g')::uuid AND mbid <> $1::text::uuid
               ORDER BY mbid LIMIT 1",
            &[&n1],
        )
        .await
        .unwrap()
        .get(0);
    let check_printed =
        async |case: &str, q: &str, want: &str, release: &str, pos: Option<(i16, i16)>| {
            let found = search(&tx, q).await.tracks;
            assert_eq!(found.len(), 1, "{case} [{q}] search len");
            assert_eq!(found[0].title, want, "{case} [{q}] search title");
            assert_eq!(
                found[0].release_mbid.as_deref(),
                Some(release),
                "{case} [{q}] search rel"
            );
            assert_eq!(found[0].position, pos, "{case} [{q}] search pos");
            let sug = suggested(q).await;
            assert_eq!(sug.len(), 1, "{case} [{q}] sug len");
            assert_eq!(sug[0].title, want, "{case} [{q}] sug title");
            assert_eq!(sug[0].art_url, art(release), "{case} [{q}] sug art");
        };
    let set_prints = async |canon: Option<&str>, alt: &str| {
        tx.execute(
            "UPDATE public.mb_track SET title = CASE release_mbid
               WHEN $1::text::uuid THEN $3::text
               WHEN $2::text::uuid THEN $4::text
               ELSE 'Other Name' END
             WHERE recording_mbid = md5('pr-t')::uuid",
            &[&n1, &n2, &canon, &alt],
        )
        .await
        .unwrap();
    };

    // Core #Night / #Nightmare cases, radio edit, and canonical print controls.
    for (case, canon, alt, q, want, rel, pos) in [
        (
            "nightmare vs night",
            Some("#Nightmare"),
            "Night",
            "#Night",
            "Night",
            &n2,
            Some((1, 1)),
        ),
        (
            "nightmare vs night",
            Some("#Nightmare"),
            "Night",
            "Night",
            "Night",
            &n2,
            Some((1, 1)),
        ),
        (
            "nightmare vs radio",
            Some("#Nightmare"),
            "Night (Radio Edit)",
            "Night",
            "Night (Radio Edit)",
            &n2,
            Some((1, 1)),
        ),
        (
            "nightmare vs radio",
            Some("#Nightmare"),
            "Night (Radio Edit)",
            "#Night",
            "Night (Radio Edit)",
            &n2,
            Some((1, 1)),
        ),
        (
            "diff vs radio",
            Some("Different Name"),
            "Night (Radio Edit)",
            "Night",
            "Night (Radio Edit)",
            &n2,
            Some((1, 1)),
        ),
        (
            "unmarked nightmare vs night",
            Some("Nightmare"),
            "Night",
            "#Night",
            "Night",
            &n2,
            Some((1, 1)),
        ),
        (
            "unmarked nightmare vs night",
            Some("Nightmare"),
            "Night",
            "Night",
            "Night",
            &n2,
            Some((1, 1)),
        ),
        (
            "unmarked nightmare vs radio",
            Some("Nightmare"),
            "Night (Radio Edit)",
            "Night",
            "Night (Radio Edit)",
            &n2,
            Some((1, 1)),
        ),
        (
            "bang vs exact",
            Some("Night!"),
            "Night",
            "Night",
            "Night",
            &n2,
            Some((1, 1)),
        ),
        (
            "bang vs exact",
            Some("Night!"),
            "Night",
            "#Night",
            "Night",
            &n2,
            Some((1, 1)),
        ),
        (
            "acoustic vs radio",
            Some("#Night (Acoustic)"),
            "Night (Radio Edit)",
            "#Night",
            "#Night (Acoustic)",
            &n1,
            Some((1, 1)),
        ),
        (
            "acoustic vs radio",
            Some("#Night (Acoustic)"),
            "Night (Radio Edit)",
            "Night",
            "Night (Radio Edit)",
            &n2,
            Some((1, 1)),
        ),
        (
            "null vs night",
            None,
            "Night",
            "#Night",
            "#Night",
            &n1,
            None,
        ),
        (
            "null vs night",
            None,
            "Night",
            "Night",
            "Night",
            &n2,
            Some((1, 1)),
        ),
        (
            "null vs radio",
            None,
            "Night (Radio Edit)",
            "Night",
            "#Night",
            &n1,
            None,
        ),
    ] {
        set_prints(canon, alt).await;
        check_printed(case, q, want, rel, pos).await;
    }

    // Multi-position on canonical: 1-1 prints #Nightmare while 2-1 prints Night.
    tx.batch_execute("SAVEPOINT sp_multipos").await.unwrap();
    set_prints(Some("#Nightmare"), "Other Name").await;
    tx.execute(
        "INSERT INTO public.mb_track (release_mbid, recording_mbid, medium_no, track_no, title)
           VALUES ($1::text::uuid, md5('pr-t')::uuid, 2, 1, 'Night')",
        &[&n1],
    )
    .await
    .unwrap();
    for q in ["#Night", "Night"] {
        check_printed("multipos canon 2-1", q, "Night", &n1, Some((2, 1))).await;
    }
    tx.batch_execute("ROLLBACK TO SAVEPOINT sp_multipos")
        .await
        .unwrap();

    // Display alias (!!* aliased to #Night) follows the same printed-title rule.
    tx.batch_execute("SAVEPOINT sp_pr_alias").await.unwrap();
    tx.batch_execute(
        "UPDATE public.mb_recording SET title = '!!*' WHERE mbid = md5('pr-t')::uuid;
         INSERT INTO public.mb_recording_display_title (recording_mbid, title)
           VALUES (md5('pr-t')::uuid, '#Night');
         SELECT public.mb_refresh_search();",
    )
    .await
    .unwrap();
    set_prints(Some("#Nightmare"), "Night").await;
    for q in ["#Night", "Night"] {
        check_printed("alias vs night", q, "Night", &n2, Some((1, 1))).await;
    }
    set_prints(Some("#Nightmare"), "Night (Radio Edit)").await;
    for q in ["#Night", "Night"] {
        check_printed("alias vs radio", q, "Night (Radio Edit)", &n2, Some((1, 1))).await;
    }
    tx.batch_execute("ROLLBACK TO SAVEPOINT sp_pr_alias")
        .await
        .unwrap();

    // Marks-only literal path: canonical !!! Studio yields to exact !!! for recording and display alias.
    tx.batch_execute("SAVEPOINT sp_pr_marks").await.unwrap();
    tx.batch_execute(
        "UPDATE public.mb_recording SET title = '!!!' WHERE mbid = md5('pr-t')::uuid;
         SELECT public.mb_refresh_search();",
    )
    .await
    .unwrap();
    set_prints(Some("!!! Studio"), "!!!").await;
    check_printed("marks rec studio vs exact", "!!!", "!!!", &n2, Some((1, 1))).await;
    tx.batch_execute(
        "UPDATE public.mb_recording SET title = '???' WHERE mbid = md5('pr-t')::uuid;
         INSERT INTO public.mb_recording_display_title (recording_mbid, title)
           VALUES (md5('pr-t')::uuid, '!!!');
         SELECT public.mb_refresh_search();",
    )
    .await
    .unwrap();
    check_printed(
        "marks alias studio vs exact",
        "!!!",
        "!!!",
        &n2,
        Some((1, 1)),
    )
    .await;
    tx.batch_execute("ROLLBACK TO SAVEPOINT sp_pr_marks")
        .await
        .unwrap();

    // Competing editions: 7 keep radio edit 8th; 8 push it out without letting #Nightmare appear.
    tx.batch_execute("SAVEPOINT sp_pr_comp").await.unwrap();
    set_prints(Some("#Nightmare"), "Night (Radio Edit)").await;
    for n in 1..=7 {
        seed_editions(&tx, &format!("Night {n}"), 2020, 5, 1).await;
    }
    tx.batch_execute("SELECT public.mb_refresh_search()")
        .await
        .unwrap();
    for q in ["Night", "#Night"] {
        let sug = suggested(q).await;
        let titles: Vec<_> = sug.iter().map(|s| s.title.as_str()).collect();
        assert_eq!(
            titles,
            [
                "Night 1",
                "Night 2",
                "Night 3",
                "Night 4",
                "Night 5",
                "Night 6",
                "Night 7",
                "Night (Radio Edit)"
            ],
            "night 7 comp [{q}]"
        );
        assert_eq!(sug[7].art_url, art(&n2), "night 7 comp [{q}] art");
    }
    seed_editions(&tx, "Night 8", 2020, 5, 1).await;
    tx.batch_execute("SELECT public.mb_refresh_search()")
        .await
        .unwrap();
    for q in ["Night", "#Night"] {
        let sug = suggested(q).await;
        let titles: Vec<_> = sug.iter().map(|s| s.title.as_str()).collect();
        assert_eq!(
            titles,
            [
                "Night 1", "Night 2", "Night 3", "Night 4", "Night 5", "Night 6", "Night 7",
                "Night 8"
            ],
            "night 8 comp [{q}]"
        );
    }
    tx.batch_execute("ROLLBACK TO SAVEPOINT sp_pr_comp")
        .await
        .unwrap();

    // Eight longer competing editions do not drop Extended Radio Version before per-recording dedup.
    tx.batch_execute("SAVEPOINT sp_pr_longcomp").await.unwrap();
    set_prints(Some("#Nightmare"), "Night (Extended Radio Version)").await;
    for n in 1..=8 {
        seed_editions(&tx, &format!("Night (Radio Edit {n})"), 2020, 5, 1).await;
    }
    tx.batch_execute("SELECT public.mb_refresh_search()")
        .await
        .unwrap();
    for q in ["Night", "#Night"] {
        let sug = suggested(q).await;
        let titles: Vec<_> = sug.iter().map(|s| s.title.as_str()).collect();
        assert_eq!(
            titles,
            [
                "Night (Radio Edit 1)",
                "Night (Radio Edit 2)",
                "Night (Radio Edit 3)",
                "Night (Radio Edit 4)",
                "Night (Radio Edit 5)",
                "Night (Radio Edit 6)",
                "Night (Radio Edit 7)",
                "Night (Radio Edit 8)",
            ],
            "long comp [{q}]"
        );
    }
    tx.batch_execute("ROLLBACK TO SAVEPOINT sp_pr_longcomp")
        .await
        .unwrap();

    // Artist matches and long-word similarity must not override title-only within-recording ranking.
    tx.batch_execute(
        "SAVEPOINT sp_artist_tie;
         UPDATE public.mb_artist SET name = 'Night Shift' WHERE mbid = md5('pr-a')::uuid;
         SELECT public.mb_refresh_search();",
    )
    .await
    .unwrap();
    set_prints(Some("#Nightmare"), "Night (Radio Edit)").await;
    for q in ["#Night", "Night"] {
        check_printed(
            "night shift vs radio",
            q,
            "Night (Radio Edit)",
            &n2,
            Some((1, 1)),
        )
        .await;
    }
    set_prints(Some("#Nightmare"), "Night").await;
    for q in ["#Night", "Night"] {
        check_printed("night shift vs exact", q, "Night", &n2, Some((1, 1))).await;
    }
    for (case, canon, alt, q, want, rel, pos) in [
        (
            "night shift null vs night",
            None,
            "Night",
            "#Night",
            "#Night",
            &n1,
            None,
        ),
        (
            "night shift null vs night",
            None,
            "Night",
            "Night",
            "Night",
            &n2,
            Some((1, 1)),
        ),
        (
            "night shift null vs radio",
            None,
            "Night (Radio Edit)",
            "Night",
            "#Night",
            &n1,
            None,
        ),
        (
            "night shift acoustic vs radio",
            Some("#Night (Acoustic)"),
            "Night (Radio Edit)",
            "#Night",
            "#Night (Acoustic)",
            &n1,
            Some((1, 1)),
        ),
        (
            "night shift acoustic vs radio",
            Some("#Night (Acoustic)"),
            "Night (Radio Edit)",
            "Night",
            "Night (Radio Edit)",
            &n2,
            Some((1, 1)),
        ),
    ] {
        set_prints(canon, alt).await;
        check_printed(case, q, want, rel, pos).await;
    }

    // Display alias under Night Shift still returns the radio edit on both paths.
    tx.batch_execute("SAVEPOINT sp_ns_alias").await.unwrap();
    tx.batch_execute(
        "UPDATE public.mb_recording SET title = '!!*' WHERE mbid = md5('pr-t')::uuid;
         INSERT INTO public.mb_recording_display_title (recording_mbid, title)
           VALUES (md5('pr-t')::uuid, '#Night');
         SELECT public.mb_refresh_search();",
    )
    .await
    .unwrap();
    set_prints(Some("#Nightmare"), "Night (Radio Edit)").await;
    for q in ["#Night", "Night"] {
        check_printed(
            "night shift alias vs radio",
            q,
            "Night (Radio Edit)",
            &n2,
            Some((1, 1)),
        )
        .await;
    }
    tx.batch_execute("ROLLBACK TO SAVEPOINT sp_ns_alias")
        .await
        .unwrap();

    // Restoring Print Artist keeps the radio edit in both paths.
    tx.batch_execute(
        "UPDATE public.mb_artist SET name = 'Print Artist' WHERE mbid = md5('pr-a')::uuid;
         SELECT public.mb_refresh_search();",
    )
    .await
    .unwrap();
    set_prints(Some("#Nightmare"), "Night (Radio Edit)").await;
    for q in ["#Night", "Night"] {
        check_printed(
            "print artist vs radio",
            q,
            "Night (Radio Edit)",
            &n2,
            Some((1, 1)),
        )
        .await;
    }

    // Long prefix words (similarity > 0.80) still lose to word-exact editions for either artist.
    tx.batch_execute(
        "UPDATE public.mb_recording SET title = '#Extraordinary' WHERE mbid = md5('pr-t')::uuid;
         SELECT public.mb_refresh_search();",
    )
    .await
    .unwrap();
    for artist in ["Print Artist", "Extraordinary Band"] {
        tx.execute(
            "UPDATE public.mb_artist SET name = $1 WHERE mbid = md5('pr-a')::uuid",
            &[&artist],
        )
        .await
        .unwrap();
        tx.batch_execute("SELECT public.mb_refresh_search()")
            .await
            .unwrap();
        set_prints(Some("#Extraordinarys"), "Extraordinary (Radio Edit)").await;
        for q in ["#Extraordinary", "Extraordinary"] {
            check_printed(artist, q, "Extraordinary (Radio Edit)", &n2, Some((1, 1))).await;
        }
        set_prints(Some("#Extraordinary 1"), "Extraordinary (Radio Edit)").await;
        check_printed(
            artist,
            "#Extraordinary",
            "#Extraordinary 1",
            &n1,
            Some((1, 1)),
        )
        .await;
        check_printed(
            artist,
            "Extraordinary",
            "Extraordinary (Radio Edit)",
            &n2,
            Some((1, 1)),
        )
        .await;
    }
    // Repeated trigrams must not qualify a longer title as whole or word-exact.
    tx.batch_execute(
        "SAVEPOINT sp_trigram_dup;
         UPDATE public.mb_artist SET name = 'Print Artist' WHERE mbid = md5('pr-a')::uuid;
         UPDATE public.mb_recording SET title = '#Banana' WHERE mbid = md5('pr-t')::uuid;
         SELECT public.mb_refresh_search();",
    )
    .await
    .unwrap();
    for (case, canon, alt, q, want, rel, pos) in [
        (
            "bananana vs banana",
            Some("#Bananana"),
            "Banana",
            "#Banana",
            "Banana",
            &n2,
            Some((1, 1)),
        ),
        (
            "bananana vs banana",
            Some("#Bananana"),
            "Banana",
            "Banana",
            "Banana",
            &n2,
            Some((1, 1)),
        ),
        (
            "bananas ctrl vs banana",
            Some("#Bananas"),
            "Banana",
            "#Banana",
            "Banana",
            &n2,
            Some((1, 1)),
        ),
        (
            "bananana vs radio",
            Some("#Bananana"),
            "Banana (Radio Edit)",
            "#Banana",
            "Banana (Radio Edit)",
            &n2,
            Some((1, 1)),
        ),
        (
            "bananana vs radio",
            Some("#Bananana"),
            "Banana (Radio Edit)",
            "Banana",
            "Banana (Radio Edit)",
            &n2,
            Some((1, 1)),
        ),
        (
            "null vs banana",
            None,
            "Banana",
            "#Banana",
            "#Banana",
            &n1,
            None,
        ),
        (
            "null vs banana",
            None,
            "Banana",
            "Banana",
            "Banana",
            &n2,
            Some((1, 1)),
        ),
        (
            "null vs banana radio",
            None,
            "Banana (Radio Edit)",
            "Banana",
            "#Banana",
            &n1,
            None,
        ),
        (
            "unmarked bananana vs radio",
            Some("Bananana"),
            "Banana (Radio Edit)",
            "Banana",
            "Banana (Radio Edit)",
            &n2,
            Some((1, 1)),
        ),
    ] {
        set_prints(canon, alt).await;
        check_printed(case, q, want, rel, pos).await;
    }

    // Artist Banana Split still picks Banana (Radio Edit) over #Bananana.
    tx.batch_execute(
        "SAVEPOINT sp_bsplit;
         UPDATE public.mb_artist SET name = 'Banana Split' WHERE mbid = md5('pr-a')::uuid;
         SELECT public.mb_refresh_search();",
    )
    .await
    .unwrap();
    set_prints(Some("#Bananana"), "Banana (Radio Edit)").await;
    check_printed(
        "banana split vs radio",
        "#Banana",
        "Banana (Radio Edit)",
        &n2,
        Some((1, 1)),
    )
    .await;
    tx.batch_execute("ROLLBACK TO SAVEPOINT sp_bsplit")
        .await
        .unwrap();

    // Display alias !!* -> #Banana follows exact whole and word-start checks.
    tx.batch_execute(
        "SAVEPOINT sp_ban_alias;
         UPDATE public.mb_recording SET title = '!!*' WHERE mbid = md5('pr-t')::uuid;
         INSERT INTO public.mb_recording_display_title (recording_mbid, title)
           VALUES (md5('pr-t')::uuid, '#Banana');
         SELECT public.mb_refresh_search();",
    )
    .await
    .unwrap();
    set_prints(Some("#Bananana"), "Banana").await;
    check_printed(
        "alias #banana vs exact",
        "#Banana",
        "Banana",
        &n2,
        Some((1, 1)),
    )
    .await;
    set_prints(Some("#Bananana"), "Banana (Radio Edit)").await;
    check_printed(
        "alias #banana vs radio",
        "#Banana",
        "Banana (Radio Edit)",
        &n2,
        Some((1, 1)),
    )
    .await;
    tx.batch_execute("ROLLBACK TO SAVEPOINT sp_ban_alias")
        .await
        .unwrap();

    // Competing editions Banana 1..7 keep Radio Edit 8th; Banana 1..8 drop #Bananana.
    tx.batch_execute("SAVEPOINT sp_ban_comp").await.unwrap();
    set_prints(Some("#Bananana"), "Banana (Radio Edit)").await;
    for n in 1..=7 {
        seed_editions(&tx, &format!("Banana {n}"), 2020, 5, 1).await;
    }
    tx.batch_execute("SELECT public.mb_refresh_search()")
        .await
        .unwrap();
    for q in ["Banana", "#Banana"] {
        let sug = suggested(q).await;
        let titles: Vec<_> = sug.iter().map(|s| s.title.as_str()).collect();
        assert_eq!(
            titles,
            [
                "Banana 1",
                "Banana 2",
                "Banana 3",
                "Banana 4",
                "Banana 5",
                "Banana 6",
                "Banana 7",
                "Banana (Radio Edit)",
            ],
            "banana 7 comp [{q}]"
        );
        assert_eq!(sug[7].art_url, art(&n2), "banana 7 comp [{q}] art");
    }
    seed_editions(&tx, "Banana 8", 2020, 5, 1).await;
    tx.batch_execute("SELECT public.mb_refresh_search()")
        .await
        .unwrap();
    for q in ["Banana", "#Banana"] {
        let sug = suggested(q).await;
        let titles: Vec<_> = sug.iter().map(|s| s.title.as_str()).collect();
        assert_eq!(
            titles,
            [
                "Banana 1", "Banana 2", "Banana 3", "Banana 4", "Banana 5", "Banana 6", "Banana 7",
                "Banana 8",
            ],
            "banana 8 comp [{q}]"
        );
    }
    tx.batch_execute("ROLLBACK TO SAVEPOINT sp_ban_comp")
        .await
        .unwrap();

    // Repeated syllable, repeated word, and repeated hyphenated syllable controls.
    for (rec, canon, alt, q) in [
        ("#Lalala", "#Lalalala", "Lalala", "#Lalala"),
        ("#Night", "#Night Night", "Night", "#Night"),
        ("#Night", "#Night Night", "Night", "Night"),
        (
            "#Super\u{2010}Hero",
            "#Super\u{2010}Hero\u{2010}Hero",
            "Super-Hero",
            "#Super\u{2010}Hero",
        ),
    ] {
        tx.execute(
            "UPDATE public.mb_recording SET title = $1 WHERE mbid = md5('pr-t')::uuid",
            &[&rec],
        )
        .await
        .unwrap();
        tx.batch_execute("SELECT public.mb_refresh_search()")
            .await
            .unwrap();
        set_prints(Some(canon), alt).await;
        check_printed(canon, q, alt, &n2, Some((1, 1))).await;
    }

    // Marks-only escaped underscore (___) measures unescaped length for word_start.
    tx.batch_execute(
        "SAVEPOINT sp_esc_marks;
         UPDATE public.mb_recording SET title = '___' WHERE mbid = md5('pr-t')::uuid;
         SELECT public.mb_refresh_search();",
    )
    .await
    .unwrap();
    set_prints(Some("___Studio"), "___ (Radio Edit)").await;
    check_printed(
        "escaped underscore vs radio",
        "___",
        "___ (Radio Edit)",
        &n2,
        Some((1, 1)),
    )
    .await;
    set_prints(Some("___ Studio"), "___").await;
    check_printed("escaped underscore exact", "___", "___", &n2, Some((1, 1))).await;
    tx.batch_execute("ROLLBACK TO SAVEPOINT sp_esc_marks")
        .await
        .unwrap();

    // Whole #Banana (5 rels) outranks #Bananana (20 rels) in tracks, albums, and artists.
    tx.batch_execute(
        "SAVEPOINT sp_trigram_cross;
         DELETE FROM public.mb_track WHERE recording_mbid = md5('pr-t')::uuid;
         DELETE FROM public.mb_recording WHERE mbid = md5('pr-t')::uuid;
         INSERT INTO public.mb_artist (mbid, name) VALUES
           (md5('tr-a1')::uuid, '#Banana'), (md5('tr-a2')::uuid, '#Bananana');
         INSERT INTO public.mb_release_group (mbid, name, artist_mbid) VALUES
           (md5('tr-g1')::uuid, '#Banana', md5('tr-a1')::uuid),
           (md5('tr-g2')::uuid, '#Bananana', md5('tr-a2')::uuid);
         INSERT INTO public.mb_release (mbid, artist_mbid, title, year, release_group_mbid)
           SELECT md5('tr-r1-' || n)::uuid, md5('tr-a1')::uuid, '#Banana', 2020, md5('tr-g1')::uuid
           FROM generate_series(1, 5) n
           UNION ALL
           SELECT md5('tr-r2-' || n)::uuid, md5('tr-a2')::uuid, '#Bananana', 2020, md5('tr-g2')::uuid
           FROM generate_series(1, 20) n;
         INSERT INTO public.mb_recording (mbid, release_mbid, title) VALUES
           (md5('tr-t1')::uuid, md5('tr-r1-1')::uuid, '#Banana'),
           (md5('tr-t2')::uuid, md5('tr-r2-1')::uuid, '#Bananana');
         INSERT INTO public.mb_track (release_mbid, recording_mbid, medium_no, track_no)
           SELECT md5('tr-r1-' || n)::uuid, md5('tr-t1')::uuid, 1, 1 FROM generate_series(1, 5) n
           UNION ALL
           SELECT md5('tr-r2-' || n)::uuid, md5('tr-t2')::uuid, 1, 1 FROM generate_series(1, 20) n;
         SELECT public.mb_refresh_search();",
    )
    .await
    .unwrap();
    for q in ["#Banana", "Banana"] {
        let res = search(&tx, q).await;
        assert_eq!(
            res.tracks
                .iter()
                .map(|t| t.title.as_str())
                .collect::<Vec<_>>(),
            ["#Banana", "#Bananana"],
            "cross tracks [{q}]"
        );
        assert_eq!(
            res.albums
                .iter()
                .map(|a| a.title.as_str())
                .collect::<Vec<_>>(),
            ["#Banana", "#Bananana"],
            "cross albums [{q}]"
        );
        assert_eq!(
            res.artists
                .iter()
                .map(|a| a.name.as_str())
                .collect::<Vec<_>>(),
            ["#Banana", "#Bananana"],
            "cross artists [{q}]"
        );
    }
    tx.batch_execute("ROLLBACK TO SAVEPOINT sp_trigram_cross")
        .await
        .unwrap();

    // Eight low-pop exact titles must not evict a high-pop prefix track in suggestions.
    tx.batch_execute(
        "SAVEPOINT sp_suggest_pop;
         INSERT INTO public.mb_artist (mbid, name) VALUES (md5('sp-a')::uuid, 'Pop Artist');
         INSERT INTO public.mb_release_group (mbid, name, artist_mbid) VALUES
           (md5('sp-g-low')::uuid, 'Low Group', md5('sp-a')::uuid),
           (md5('sp-g-hi')::uuid, 'High Group', md5('sp-a')::uuid);
         INSERT INTO public.mb_release (mbid, artist_mbid, title, year, release_group_mbid)
           SELECT md5('sp-rl-' || n)::uuid, md5('sp-a')::uuid, 'Low Group', 2020, md5('sp-g-low')::uuid
           FROM generate_series(1, 5) n
           UNION ALL
           SELECT md5('sp-rh-' || n)::uuid, md5('sp-a')::uuid, 'High Group', 2020, md5('sp-g-hi')::uuid
           FROM generate_series(1, 50) n;
         INSERT INTO public.mb_recording (mbid, release_mbid, title)
           SELECT md5('sp-tl-' || n)::uuid, md5('sp-rl-1')::uuid, 'Zzwhole' FROM generate_series(1, 8) n
           UNION ALL
           SELECT md5('sp-th')::uuid, md5('sp-rh-1')::uuid, 'Zzwhole Story';
         INSERT INTO public.mb_track (release_mbid, recording_mbid, medium_no, track_no)
           SELECT md5('sp-rl-' || r)::uuid, md5('sp-tl-' || n)::uuid, 1, n
           FROM generate_series(1, 5) r, generate_series(1, 8) n
           UNION ALL
           SELECT md5('sp-rh-' || r)::uuid, md5('sp-th')::uuid, 1, 1 FROM generate_series(1, 50) r;
         SELECT public.mb_refresh_search();",
    )
    .await
    .unwrap();
    let sug = suggested("Zzwhole").await;
    assert_eq!(
        sug.first().map(|s| s.title.as_str()),
        Some("Zzwhole Story"),
        "suggest high-pop prefix [Zzwhole]"
    );
    tx.batch_execute(
        "UPDATE public.mb_recording SET title = '#Zzwhole'
           WHERE mbid IN (SELECT md5('sp-tl-' || n)::uuid FROM generate_series(1, 8) n);
         UPDATE public.mb_recording SET title = '#Zzwhole Story' WHERE mbid = md5('sp-th')::uuid;
         SELECT public.mb_refresh_search();",
    )
    .await
    .unwrap();
    for q in ["Zzwhole", "#Zzwhole"] {
        let sug = suggested(q).await;
        assert_eq!(
            sug.first().map(|s| s.title.as_str()),
            Some("#Zzwhole Story"),
            "suggest high-pop marked prefix [{q}]"
        );
    }
    // Popularity alone would drop Nightfall. Alphabetical order would drop
    // the higher-scoring print behind 301 editions of other recordings.
    seed_group(&tx, "Symphony", 6).await;
    tx.batch_execute(
        "INSERT INTO public.mb_recording (mbid, release_mbid, title)
           SELECT md5('symphony-' || n)::uuid, md5('Symphonyrelease1')::uuid,
                  'Zznight at the Symphony ' || n FROM generate_series(1, 301) n;
         INSERT INTO public.mb_track (release_mbid, recording_mbid, medium_no, track_no, title)
           SELECT md5('Symphonyrelease1')::uuid, md5('symphony-' || n)::uuid, disc, n + 1,
                  CASE WHEN disc = 2 THEN 'Zzprint' END
           FROM generate_series(1, 301) n, generate_series(1, 2) disc;
         UPDATE public.mb_recording SET title = 'Zznightfall' WHERE mbid = md5('sp-tl-1')::uuid;
         UPDATE public.mb_track SET title = 'Zzprint Story' WHERE release_mbid = md5('sp-rh-1')::uuid;
         SELECT public.mb_refresh_search();",
    )
    .await
    .unwrap();
    for (q, winner) in [("Zznight", "Zznightfall"), ("Zzprint", "Zzprint Story")] {
        let sug = suggested(q).await;
        assert_eq!(sug.first().map(|s| s.title.as_str()), Some(winner), "{q}");
    }
    tx.batch_execute(
        "ROLLBACK TO SAVEPOINT sp_suggest_pop;
         ROLLBACK TO SAVEPOINT sp_trigram_dup;
         ROLLBACK TO SAVEPOINT sp_artist_tie;
         ROLLBACK TO SAVEPOINT sp_printed_rank",
    )
    .await
    .unwrap();

    // Reuse sig-t (#Zzsignal) alone so no duplicate #Zzsignal matches and fewer refreshes run.
    tx.batch_execute("SAVEPOINT sp_canon_playable")
        .await
        .unwrap();
    let playable_of = |rec_id: &str, copies: &[(&str, (i16, i16), &str)]| {
        let mut p = crate::catalogue::Playable::default();
        for &(rel, pos, tid) in copies {
            p.add(
                rec_id.to_owned(),
                crate::catalogue::Audio {
                    release: Some(rel.to_owned()),
                    track_id: Some(tid.to_owned()),
                    position: Some(pos),
                },
            );
        }
        p
    };
    let check_playable = async |case: &str,
                                q: &str,
                                want_title: &str,
                                want_rel: &str,
                                want_pos: Option<(i16, i16)>,
                                copies: &[(&str, (i16, i16), &str)],
                                want_avail: bool,
                                want_tid: Option<&str>| {
        let mut found = search(&tx, q).await.tracks;
        assert_eq!(found.len(), 1, "{case} [{q}] len");
        let hit = &mut found[0];
        assert_eq!(hit.title, want_title, "{case} [{q}] title");
        assert_eq!(
            hit.release_mbid.as_deref(),
            Some(want_rel),
            "{case} [{q}] rel"
        );
        assert_eq!(hit.position, want_pos, "{case} [{q}] pos");
        let avail = playable_of(&hit.mbid, copies);
        hit.set_playable(&avail);
        assert_eq!(hit.available, want_avail, "{case} [{q}] available");
        assert_eq!(hit.track_id.as_deref(), want_tid, "{case} [{q}] track_id");
        let sug = suggested(q).await;
        assert_eq!(sug.len(), 1, "{case} [{q}] sug len");
        assert_eq!(sug[0].title, want_title, "{case} [{q}] sug title");
        assert_eq!(
            sug[0].release_mbid.as_deref(),
            Some(want_rel),
            "{case} [{q}] sug rel"
        );
        assert_eq!(sug[0].position, want_pos, "{case} [{q}] sug pos");
        assert_eq!(
            sug[0].is_playable(&avail),
            want_avail,
            "{case} [{q}] sug is_playable"
        );
        let composed = crate::catalogue_suggest::compose(sug, &avail);
        assert_eq!(
            composed[0].available,
            Some(want_avail),
            "{case} [{q}] sug compose available"
        );
    };
    let set_sig_prints = async |canon: Option<&str>, alt: &str| {
        tx.execute(
            "UPDATE public.mb_track SET title = CASE release_mbid
               WHEN $1::text::uuid THEN $3::text
               WHEN $2::text::uuid THEN $4::text
               ELSE 'Other Name' END
             WHERE recording_mbid = md5('sig-t')::uuid",
            &[&rel1, &rel2, &canon, &alt],
        )
        .await
        .unwrap();
    };
    let set_sig_rec = async |rec: &str, alias: Option<&str>| {
        tx.execute(
            "DELETE FROM public.mb_recording_display_title WHERE recording_mbid = md5('sig-t')::uuid",
            &[],
        )
        .await
        .unwrap();
        tx.execute(
            "UPDATE public.mb_recording SET title = $1 WHERE mbid = md5('sig-t')::uuid",
            &[&rec],
        )
        .await
        .unwrap();
        if let Some(a) = alias {
            tx.execute(
                "INSERT INTO public.mb_recording_display_title (recording_mbid, title)
                   VALUES (md5('sig-t')::uuid, $1)",
                &[&a],
            )
            .await
            .unwrap();
        }
        tx.batch_execute("SELECT public.mb_refresh_search()")
            .await
            .unwrap();
    };
    let only_rel2 = [(rel2.as_str(), (1, 1), "other-copy")];
    let wrong_pos_rel1 = [
        (rel2.as_str(), (1, 1), "other-copy"),
        (rel1.as_str(), (2, 1), "wrong-pos-copy"),
    ];
    let has_rel1 = [
        (rel2.as_str(), (1, 1), "other-copy"),
        (rel1.as_str(), (1, 1), "canon-copy"),
    ];
    let only_rel1 = [(rel1.as_str(), (1, 1), "canon-copy")];
    let check_canon_matrix = async |case: &str, canon: &str, qs: &[&str]| {
        set_sig_prints(Some(canon), "Other Name").await;
        for &q in qs {
            check_playable(case, q, canon, &rel1, Some((1, 1)), &only_rel2, false, None).await;
            check_playable(
                case,
                q,
                canon,
                &rel1,
                Some((1, 1)),
                &wrong_pos_rel1,
                false,
                None,
            )
            .await;
            check_playable(
                case,
                q,
                canon,
                &rel1,
                Some((1, 1)),
                &has_rel1,
                true,
                Some("canon-copy"),
            )
            .await;
        }
    };
    // #Zzsignal is already indexed in mb_search_track (no refresh needed).
    check_canon_matrix(
        "canon radio",
        "Zzsignal (Radio Edit)",
        &["Zzsignal", "#Zzsignal"],
    )
    .await;
    check_canon_matrix("canon exact", "Zzsignal", &["Zzsignal", "#Zzsignal"]).await;
    check_canon_matrix(
        "canon acoustic",
        "#Zzsignal (Acoustic)",
        &["#Zzsignal", "Zzsignal"],
    )
    .await;
    set_sig_prints(None, "Other Name").await;
    check_playable(
        "null canon",
        "#Zzsignal",
        "#Zzsignal",
        &rel1,
        None,
        &only_rel2,
        true,
        Some("other-copy"),
    )
    .await;
    set_sig_prints(Some("Other Name"), "Zzsignal (Radio Edit)").await;
    check_playable(
        "noncanon radio",
        "Zzsignal",
        "Zzsignal (Radio Edit)",
        &rel2,
        Some((1, 1)),
        &only_rel1,
        false,
        None,
    )
    .await;
    check_playable(
        "noncanon radio",
        "Zzsignal",
        "Zzsignal (Radio Edit)",
        &rel2,
        Some((1, 1)),
        &only_rel2,
        true,
        Some("other-copy"),
    )
    .await;
    set_sig_rec("!!*", Some("#Zzsignal")).await;
    check_canon_matrix(
        "alias radio",
        "Zzsignal (Radio Edit)",
        &["Zzsignal", "#Zzsignal"],
    )
    .await;
    check_canon_matrix(
        "alias acoustic",
        "#Zzsignal (Acoustic)",
        &["#Zzsignal", "Zzsignal"],
    )
    .await;
    set_sig_rec("!!!", None).await;
    check_canon_matrix("marks radio", "!!! (Radio Edit)", &["!!!"]).await;
    set_sig_prints(None, "!!! (Radio Edit)").await;
    check_playable(
        "null marks canon",
        "!!!",
        "!!!",
        &rel1,
        None,
        &only_rel2,
        true,
        Some("other-copy"),
    )
    .await;
    set_sig_rec("???", Some("!!!")).await;
    check_canon_matrix("marks alias radio", "!!! (Radio Edit)", &["!!!"]).await;
    tx.batch_execute("ROLLBACK TO SAVEPOINT sp_canon_playable")
        .await
        .unwrap();
}

/// Request sends a song row's recording, release and position as search and lyrics return them.
/// Zzrv's first release lists its song at 1-1 and 2-1, and a row without a position is still a
/// request on that release.
#[tokio::test]
async fn a_song_row_is_requested_on_the_release_it_shows() {
    use crate::member_playlists::Place;
    use crate::track_requests::{resolve_selection_on, TargetKind};
    let mut client = connect().await;
    let tx = client.transaction().await.unwrap();
    seed_group(&tx, "Zzrv", 5).await;
    tx.batch_execute("SELECT public.mb_refresh_search()")
        .await
        .unwrap();
    let first = release(&tx, "Zzrv", 1).await;
    let found = search(&tx, "zzrv song").await;
    let [song] = &found.tracks[..] else {
        panic!("one song row: {:?}", found.tracks);
    };
    let lyrics = recordings(&tx, std::slice::from_ref(&song.mbid))
        .await
        .unwrap();
    for row in [song, &lyrics[0]] {
        assert_eq!(
            (row.release_mbid.as_deref(), row.position),
            (Some(first.as_str()), None)
        );
        let place = row.position.map(|(medium_no, track_no)| Place {
            medium_no,
            track_no,
        });
        let asked = resolve_selection_on(
            &tx,
            TargetKind::Recording,
            &row.mbid,
            row.release_mbid.as_deref(),
            place,
        );
        let target = asked.await.unwrap().expect("the row's song on its release");
        assert_eq!(
            (target.release_mbid.as_deref(), target.place),
            (Some(first.as_str()), place)
        );
    }
}

#[tokio::test]
async fn a_track_row_shows_the_title_its_release_prints() {
    use crate::catalogue_suggest::{parse_suggest_query, suggest_mirror, Kind};
    let mut client = connect().await;
    let tx = client.transaction().await.unwrap();
    before_titles(&tx).await;
    (tx.batch_execute(crate::catalogue::checkpoints::CONFIRMED)
        .await)
        .unwrap();
    seed(&tx, &[("Zzqt Song", 0)]).await;
    let row = async |q: &str| {
        let found = search(&tx, q).await;
        (found.tracks.iter())
            .map(|t| format!("{} {} {:?}", t.title, t.mbid, t.release_mbid))
            .collect::<Vec<_>>()
    };
    let typed = async |q: &str| {
        let query = parse_suggest_query(&format!("q={}", q.replace(' ', "+"))).unwrap();
        let found = suggest_mirror(&tx, &query).await.unwrap();
        (found.iter())
            .filter(|s| s.kind == Kind::Track)
            .map(|s| format!("{} {}", s.title, s.mbid))
            .collect::<Vec<_>>()
    };
    let (absent, absent_typed) = (row("zzqt song").await, typed("zzqt so").await);
    assert_eq!(absent.len(), 1);
    assert!(absent[0].starts_with("Zzqt Song "));

    // The mirror gains the column (rolled back with the transaction), empty at first.
    tx.batch_execute(TITLES).await.unwrap();
    assert_eq!(row("zzqt song").await, absent);
    assert_eq!(typed("zzqt so").await, absent_typed);

    // The row's release prints its own title; another edition's does not show.
    let shown: String = tx
        .query_one(
            "SELECT release_mbid::text FROM public.mb_search_track WHERE title = 'Zzqt Song'",
            &[],
        )
        .await
        .unwrap()
        .get(0);
    tx.batch_execute(&format!(
        "UPDATE public.mb_track SET title = 'Zzqt Song (Peel Session)' WHERE release_mbid = '{shown}';
         UPDATE public.mb_track SET title = 'Zzqt Song (Demo)'
           WHERE recording_mbid = (SELECT recording_mbid FROM public.mb_track WHERE release_mbid = '{shown}')
             AND release_mbid <> '{shown}';"
    ))
    .await
    .unwrap();
    let titled = row("zzqt song").await;
    assert_eq!(
        titled,
        [absent[0].replacen("Zzqt Song ", "Zzqt Song (Peel Session) ", 1)]
    );
    assert!(titled[0].ends_with(&format!("Some(\"{shown}\")")));
    assert_eq!(
        typed("zzqt so").await,
        [absent_typed[0].replacen("Zzqt Song ", "Zzqt Song (Peel Session) ", 1)]
    );
    // An edition's own words are not searchable until the mirror indexes them.
    assert_eq!(row("peel session").await, Vec::<String>::new());
}

#[tokio::test]
async fn an_edition_is_found_by_its_own_words_only_where_the_mirror_indexes_them() {
    use crate::catalogue_suggest::{parse_suggest_query, suggest_mirror, Kind};
    let mut client = connect().await;
    let tx = client.transaction().await.unwrap();
    before_titles(&tx).await;
    (tx.batch_execute(crate::catalogue::checkpoints::CONFIRMED)
        .await)
        .unwrap();
    // Zzqe has the five releases search needs; Xxkj, with three, is never searched.
    seed_group(&tx, "Zzqe", 5).await;
    seed_group(&tx, "Xxkj", 3).await;
    tx.batch_execute("SELECT public.mb_refresh_search()")
        .await
        .unwrap();
    let [first, peel, clean] = [1, 3, 4].map(|n| release(&tx, "Zzqe", n));
    let (first, peel, clean) = (first.await, peel.await, clean.await);
    let small = release(&tx, "Xxkj", 1).await;
    let rows = async |q: &str| {
        let found = search(&tx, q).await;
        (found.tracks.iter())
            .map(|t| {
                let at = t
                    .position
                    .map(|(d, n)| format!(" {d}-{n}"))
                    .unwrap_or_default();
                format!(
                    "{} {}{at}",
                    t.title,
                    t.release_mbid.as_deref().unwrap_or("-")
                )
            })
            .collect::<Vec<_>>()
    };
    let typed = async |q: &str| {
        let query = parse_suggest_query(&format!("q={}", q.replace(' ', "+"))).unwrap();
        let found = suggest_mirror(&tx, &query).await.unwrap();
        (found.iter())
            .filter(|s| s.kind == Kind::Track)
            // A suggestion names its release through its art.
            .map(|s| format!("{} {}", s.title, s.art_url.as_deref().unwrap_or("-")))
            .collect::<Vec<_>>()
    };
    let art = |release: &str| format!("/v1/releases/{release}/art");
    let song = vec![format!("Zzqe Song {first}")];
    let typed_song = vec![format!("Zzqe Song {}", art(&first))];
    let nothing = Vec::<String>::new();
    let ordinary = async || {
        assert_eq!(rows("zzqe song").await, song);
        assert_eq!(typed("zzqe so").await, typed_song);
        assert_eq!(rows("xxkj song").await, nothing);
        assert_eq!(typed("xxkj so").await, nothing);
    };
    let editions = [
        (
            "peel session",
            format!("Zzqe Song (Peel Session) {peel} 1-1"),
        ),
        (
            "zzqe peel session",
            format!("Zzqe Song (Peel Session) {peel} 1-1"),
        ),
        ("song reprise", format!("Zzqe Song (Reprise) {first} 2-1")),
        ("song clean", format!("Zzqe Song (Clean) {clean} 1-1")),
    ];
    let unfound = async || {
        for (q, _) in &editions {
            assert_eq!(rows(q).await, nothing, "{q}");
        }
        assert_eq!(typed("zzqe song (p").await, nothing);
    };
    let found = async || {
        for (q, want) in &editions {
            assert_eq!(rows(q).await, std::slice::from_ref(want), "{q}");
        }
        let want = format!("Zzqe Song (Peel Session) {}", art(&peel));
        assert_eq!(typed("zzqe song (p").await, [want]);
    };
    let name = |release: &str, disc: i32, title: &str| {
        format!(
            "UPDATE public.mb_track SET title = '{title}' WHERE release_mbid = '{release}' AND medium_no = {disc};"
        )
    };
    let publish = [
        name(&peel, 1, "Zzqe Song (Peel Session)"),
        name(&first, 2, "Zzqe Song (Reprise)"),
        name(&clean, 1, "Zzqe Song (Clean)"),
        name(&small, 1, "Xxkj Song (Peel Session)"),
    ]
    .concat();

    // Before 0105, with it empty, and with titles the mirror cannot search yet.
    ordinary().await;
    unfound().await;
    tx.batch_execute(TITLES).await.unwrap();
    ordinary().await;
    tx.batch_execute(&publish).await.unwrap();
    ordinary().await;
    unfound().await;

    // Indexed: each edition is found by its own words, on its own release and position. The
    // song's own name still finds the song, and the small album stays unsearched.
    tx.batch_execute(EDITION_INDEX).await.unwrap();
    ordinary().await;
    found().await;
    // Every word counts: Xxkj's own Peel Session is never searched, and Zzqe's lacks "xxkj".
    assert_eq!(rows("xxkj peel session").await, nothing);

    // Rolling back the title load clears the titles; going forward again publishes them again.
    tx.batch_execute("UPDATE public.mb_track SET title = NULL WHERE title IS NOT NULL")
        .await
        .unwrap();
    ordinary().await;
    unfound().await;
    tx.batch_execute(&publish).await.unwrap();
    found().await;
    // A corrected title is found by its new words, not its old ones, though it keeps "session".
    tx.batch_execute(&name(&clean, 1, "Zzqe Song (Radio Clean)"))
        .await
        .unwrap();
    assert_eq!(
        rows("song radio clean").await,
        [format!("Zzqe Song (Radio Clean) {clean} 1-1")]
    );
    tx.batch_execute(&name(&peel, 1, "Zzqe Song (Maida Vale Session)"))
        .await
        .unwrap();
    assert_eq!(rows("peel session").await, nothing);
    assert_eq!(
        rows("maida vale session").await,
        [format!("Zzqe Song (Maida Vale Session) {peel} 1-1")]
    );

    every_matching_edition_is_ranked(&tx).await;
    loose_editions_hide_no_close_one(&tx).await;

    // Dropping the index takes edition words back out of search; nothing else changes.
    tx.batch_execute("DROP VIEW public.mb_search_edition")
        .await
        .unwrap();
    ordinary().await;
    unfound().await;
}

/// `releases` editions titled `title`, all of `year`, spread over `songs` songs that share no word with it.
async fn seed_editions(tx: &Transaction<'_>, title: &str, year: i32, releases: i32, songs: i32) {
    tx.batch_execute(&format!(
        "INSERT INTO public.mb_artist (mbid, name) VALUES (md5('{title}')::uuid, 'Vqx');
         INSERT INTO public.mb_release_group (mbid, name, artist_mbid)
           VALUES (md5('{title} group')::uuid, 'Vqx', md5('{title}')::uuid);
         INSERT INTO public.mb_release (mbid, artist_mbid, title, year, release_group_mbid)
           SELECT md5('{title} release' || n)::uuid, md5('{title}')::uuid, 'Vqx', {year}, md5('{title} group')::uuid
           FROM generate_series(0, {releases} - 1) n;
         INSERT INTO public.mb_recording (mbid, release_mbid, title)
           SELECT md5('{title} song' || n)::uuid, md5('{title} release' || n)::uuid, 'Vqx'
           FROM generate_series(0, {songs} - 1) n;
         INSERT INTO public.mb_track (release_mbid, recording_mbid, medium_no, track_no, title)
           SELECT md5('{title} release' || n)::uuid, md5('{title} song' || n % {songs})::uuid, 1, 1, '{title}'
           FROM generate_series(0, {releases} - 1) n;"
    ))
    .await
    .unwrap();
}

/// A long search still shows the page its close editions fill after filtering and deduplication.
async fn loose_editions_hide_no_close_one(tx: &Transaction<'_>) {
    let cases = [
        (
            "blue moon over the river year:1990-1999",
            ("live blue moon bonus mix over the river", 1980, 300),
            "live blue moon over the river",
        ),
        (
            "green lake under a mountain",
            ("live green lake bonus mix under a mountain", 1995, 1),
            "live green lake under a mountain",
        ),
    ];
    for (_, (loose, year, songs), close) in cases {
        seed_editions(tx, loose, year, 300, songs).await;
        seed_editions(tx, close, 1995, 25, 25).await;
    }
    tx.batch_execute("SELECT public.mb_refresh_search()")
        .await
        .unwrap();
    let mut pages = Vec::new();
    for (q, _, close) in cases {
        let raw = url::form_urlencoded::Serializer::new(String::new())
            .extend_pairs([("q", q), ("type", "track"), ("limit", "25")])
            .finish();
        let query = parse_search_query(&raw).unwrap();
        let found = search_mirror(tx, &query, None).await.unwrap().tracks;
        // Equal scores and titles, so the page is in id order.
        let want: Vec<String> = tx
            .query_one(
                "SELECT array_agg(id::text ORDER BY id)
                 FROM (SELECT md5($1 || ' song' || n)::uuid AS id FROM generate_series(0, 24) n) s",
                &[&close],
            )
            .await
            .unwrap()
            .get(0);
        let right = found.iter().map(|t| (&t.mbid, t.title.as_str()));
        pages.push((q, found.len(), right.eq(want.iter().map(|id| (id, close)))));
    }
    assert_eq!(pages, cases.map(|(q, ..)| (q, 25, true)));
}

/// `songs` songs of one album with `releases` releases, so each song's popularity is `releases`. Track `n`,
/// on release `n % releases`, prints song `n % songs` as `printed`, an SQL text of `n`. No other name shares
/// a word with it.
async fn seed_printed(
    tx: &Transaction<'_>,
    album: &str,
    (releases, songs): (i32, i32),
    printed: &str,
) {
    let tracks = releases.max(songs);
    tx.batch_execute(&format!(
        "INSERT INTO public.mb_artist (mbid, name) VALUES (md5('{album}')::uuid, 'Vqx');
         INSERT INTO public.mb_release_group (mbid, name, artist_mbid)
           VALUES (md5('{album} group')::uuid, 'Vqx', md5('{album}')::uuid);
         INSERT INTO public.mb_release (mbid, artist_mbid, title, year, release_group_mbid)
           SELECT md5('{album} release' || n)::uuid, md5('{album}')::uuid, 'Vqx', 2001, md5('{album} group')::uuid
           FROM generate_series(0, {releases} - 1) n;
         INSERT INTO public.mb_recording (mbid, release_mbid, title)
           SELECT md5('{album} song' || n)::uuid, md5('{album} release' || n % {releases})::uuid, 'Vqx'
           FROM generate_series(0, {songs} - 1) n;
         INSERT INTO public.mb_track (release_mbid, recording_mbid, medium_no, track_no, title)
           SELECT md5('{album} release' || n % {releases})::uuid, md5('{album} song' || n % {songs})::uuid,
                  1, n / {releases} + 1, {printed}
           FROM generate_series(0, {tracks} - 1) n;"
    ))
    .await
    .unwrap();
}

/// Hundreds of editions match before the ones that belong on the page (#3306), then over 10000, where the
/// search reads the most released songs first. The page is the same whatever the order PostgreSQL reads them in.
async fn every_matching_edition_is_ranked(tx: &Transaction<'_>) {
    seed_printed(tx, "crowd", (900, 900), "'Zzmo qv ' || n").await;
    seed_printed(tx, "tagged", (5, 1), "'Zzmo qv zzpl'").await;
    seed_printed(tx, "equal", (900, 900), "'Zzor Quen'").await;
    let once = "CASE n WHEN 0 THEN 'Zzor Quen' END";
    seed_printed(tx, "popular", (1200, 1), once).await;
    seed_printed(tx, "often", (900, 1), "'Zzhi Tarn'").await;
    seed_printed(tx, "seldom", (5, 1), "'Zzhi Tarn'").await;
    // The songs read first are enough: no other has the releases to reach the page.
    seed_printed(tx, "loud", (50, 1300), "'Live Zzba Kelm'").await;
    seed_printed(tx, "quiet", (5, 10000), "'Live Zzba Kelm'").await;
    seed_printed(tx, "loudest", (120, 12), "'Live Zzba Kelm'").await;
    // They are not: a closer title needs fewer releases, and the words may be on none of them.
    seed_printed(tx, "known", (50, 1300), "'Live Zzfu Dorn'").await;
    seed_printed(tx, "unknown", (5, 10000), "'Live Zzfu Dorn'").await;
    seed_printed(tx, "closer", (30, 3), "'(Zzfu Dorn)'").await;
    seed_printed(tx, "worded", (5, 2), "'Live Zzfu Dorn Olm'").await;
    // Ten songs that start with the search fill the page. An edition titled exactly that takes the last one's
    // place with as few as 5 releases: 1 + 0.85 + 0.3 * ln(1 + 5) = 2.387 beats 0.8 + 0.35 + 0.3 * ln(1 + 60) = 2.383.
    seed_printed(tx, "ahead", (120, 9), "NULL").await;
    seed_printed(tx, "displaced", (60, 1), "NULL").await;
    seed_printed(tx, "borderline", (5, 1), "'Zzvu'").await;
    // With a tag alone only the releases count. An edition takes the last song's place when its song has more.
    seed_printed(tx, "heard", (1100, 9), "NULL").await;
    seed_printed(tx, "printed", (1050, 1), "'Olm Zzta'").await;
    seed_printed(tx, "passed", (1000, 1), "NULL").await;
    seed_printed(tx, "beyond", (70, 1), "'Olm Zzvu'").await;
    // A weak exact match sits first in `starts` without lowering the bar; `prefix_edge` and `exact_edge`
    // sit right above the split `prefixed` (51) and `exact` (9) thresholds.
    seed_printed(tx, "ahead_wk", (200, 8), "NULL").await;
    seed_printed(tx, "tenth_wk", (100, 2), "NULL").await;
    seed_printed(tx, "weak_exact", (5, 1), "NULL").await;
    seed_printed(tx, "prefix_edge", (52, 1), "'Zzwk!'").await;
    seed_printed(tx, "exact_edge", (9, 1), "'Zzwk'").await;
    tx.batch_execute(
        "UPDATE public.mb_recording SET title = 'Zzvu Kelm Dorn'
         WHERE mbid IN (SELECT md5('ahead song' || n)::uuid FROM generate_series(0, 8) n
                        UNION ALL SELECT md5('displaced song0')::uuid);
         UPDATE public.mb_recording SET title = 'Kelm Zzta'
         WHERE mbid IN (SELECT md5('heard song' || n)::uuid FROM generate_series(0, 8) n
                        UNION ALL SELECT md5('passed song0')::uuid);
         UPDATE public.mb_recording SET title = 'Zzwk Kelm Dorn'
         WHERE mbid IN (SELECT md5('ahead_wk song' || n)::uuid FROM generate_series(0, 7) n
                        UNION ALL SELECT md5('tenth_wk song' || n)::uuid FROM generate_series(0, 1) n);
         UPDATE public.mb_recording SET title = 'Zzwk'
         WHERE mbid = md5('weak_exact song0')::uuid",
    )
    .await
    .unwrap();
    tx.batch_execute("ANALYZE public.mb_track; SELECT public.mb_refresh_search()")
        .await
        .unwrap();
    let mut wrong = Vec::new();
    // Each page: the first songs, by id, of so many of one album with equal scores, then of the next.
    for (q, page) in [
        ("qv track:zzpl", &[("tagged", 1, 1)][..]),
        ("track:zzpl", &[("tagged", 1, 1)]),
        ("zzor quen", &[("popular", 1, 1), ("equal", 900, 9)]),
        ("zzhi tarn", &[("often", 1, 1), ("seldom", 1, 1)]),
        ("zzba kelm", &[("loudest", 12, 10)]),
        ("zzfu dorn", &[("closer", 3, 3), ("known", 1300, 7)]),
        ("zzfu dorn olm", &[("worded", 2, 2)]),
        ("zzvu", &[("ahead", 9, 9), ("borderline", 1, 1)]),
        (
            "zzwk",
            &[
                ("ahead_wk", 8, 8),
                ("prefix_edge", 1, 1),
                ("exact_edge", 1, 1),
            ],
        ),
        // Few songs have the 1000 releases to reach this page, and over 1000 songs have the 60 for the next.
        ("track:zzta", &[("heard", 9, 9), ("printed", 1, 1)]),
        ("track:zzvu", &[("ahead", 9, 9), ("beyond", 1, 1)]),
    ] {
        let found: Vec<_> = (search(tx, q).await.tracks.into_iter())
            .map(|t| t.mbid)
            .collect();
        let mut want = Vec::new();
        for (album, songs, shown) in page {
            let ids: Vec<String> = tx
                .query_one(
                    "SELECT ARRAY(SELECT id::text FROM (SELECT md5($1 || ' song' || n)::uuid AS id
                                                        FROM generate_series(0, $2 - 1) n) s
                                  ORDER BY id LIMIT $3)",
                    &[album, songs, &i64::from(*shown)],
                )
                .await
                .unwrap()
                .get(0);
            want.extend(ids);
        }
        if found != want {
            let kept = want.iter().filter(|id| found.contains(id)).count();
            wrong.push(format!(
                "{q}: {} rows, {kept} of the right {}",
                found.len(),
                want.len()
            ));
        }
    }
    assert_eq!(wrong, Vec::<String>::new());
}

#[tokio::test]
async fn an_edition_title_is_shown_and_searched_only_while_the_mirror_confirms_it() {
    use crate::catalogue::checkpoints::{unreadable, STEPS};
    use crate::catalogue_suggest::{parse_suggest_query, suggest_mirror, Kind};
    let mut client = connect().await;
    let tx = client.transaction().await.unwrap();
    before_titles(&tx).await;
    (tx.batch_execute(crate::catalogue::checkpoints::CONFIRMED)
        .await)
        .unwrap();
    seed_group(&tx, "Zzqw", 5).await;
    let [first, peel] = [1, 3].map(|n| release(&tx, "Zzqw", n));
    let (first, peel) = (first.await, peel.await);
    tx.batch_execute(&format!(
        "{TITLES};
         UPDATE public.mb_track SET title = 'Zzqw Song (Single)' WHERE release_mbid = '{first}' AND medium_no = 1;
         UPDATE public.mb_track SET title = 'Zzqw Song (Peel Session)' WHERE release_mbid = '{peel}';
         SELECT public.mb_refresh_search();
         {EDITION_INDEX}"
    ))
    .await
    .unwrap();
    let rows = async |q: &str| {
        let found = search(&tx, q).await;
        (found.tracks.iter())
            .map(|t| format!("{} {}", t.title, t.release_mbid.as_deref().unwrap_or("-")))
            .collect::<Vec<_>>()
    };
    let typed = async |q: &str| {
        let query = parse_suggest_query(&format!("q={}", q.replace(' ', "+"))).unwrap();
        let found = suggest_mirror(&tx, &query).await.unwrap();
        (found.iter())
            .filter(|s| s.kind == Kind::Track)
            .map(|s| format!("{} {}", s.title, s.art_url.as_deref().unwrap_or("-")))
            .collect::<Vec<_>>()
    };
    let art = |release: &str| format!("/v1/releases/{release}/art");
    // What each read shows with the titles confirmed, then without them: the song, by the title
    // its first release prints or its own, and the Peel Session by its words, or nothing.
    let read = async || {
        [
            rows("zzqw song").await,
            typed("zzqw so").await,
            rows("peel session").await,
            typed("zzqw song (p").await,
        ]
    };
    let confirmed = [
        vec![format!("Zzqw Song (Single) {first}")],
        vec![format!("Zzqw Song (Single) {}", art(&first))],
        vec![format!("Zzqw Song (Peel Session) {peel}")],
        vec![format!("Zzqw Song (Peel Session) {}", art(&peel))],
    ];
    let recorded = [
        vec![format!("Zzqw Song {first}")],
        vec![format!("Zzqw Song {}", art(&first))],
        Vec::new(),
        Vec::new(),
    ];
    let mut wrong = Vec::new();
    for (step, sql, shown) in STEPS {
        tx.batch_execute(sql).await.unwrap();
        let want = if shown { &confirmed } else { &recorded };
        let got = read().await;
        if &got != want {
            wrong.push(format!("{step}: {got:?}"));
        }
    }
    tx.batch_execute(&unreadable("nntune_titles_search", "public, "))
        .await
        .unwrap();
    let got = read().await;
    if got != recorded {
        wrong.push(format!("unreadable: {got:?}"));
    }
    tx.batch_execute("RESET ROLE").await.unwrap();
    assert_eq!(read().await, confirmed, "readable again");
    assert_eq!(wrong, Vec::<String>::new());
}

/// An album with one release is found like any other: searched and typed with missing music
/// shown, and while it is playable with missing music hidden, once, under its own release group.
#[tokio::test]
async fn an_album_of_one_release_is_found_like_any_other() {
    let mut client = connect().await;
    let tx = client.transaction().await.unwrap();
    for (name, releases) in [("Qqhl Harbour", 1), ("Qqhl Paper", 2)] {
        seed_group(&tx, name, releases).await;
    }
    tx.batch_execute("SELECT public.mb_refresh_search()")
        .await
        .unwrap();
    let id = |name: &str, kind: &str| {
        let sql = "SELECT md5($1 || $2)::uuid::text";
        let (name, kind) = (name.to_owned(), kind.to_owned());
        let tx = &tx;
        async move {
            tx.query_one(sql, &[&name, &kind])
                .await
                .unwrap()
                .get::<_, String>(0)
        }
    };
    let albums = |found: &SearchResults| -> Vec<(String, String)> {
        (found.albums.iter())
            .map(|a| (a.title.clone(), a.mbid.clone()))
            .collect()
    };
    let harbour = ("Qqhl Harbour".to_owned(), id("Qqhl Harbour", "group").await);
    let paper = ("Qqhl Paper".to_owned(), id("Qqhl Paper", "group").await);

    assert_eq!(
        albums(&search(&tx, "qqhl").await),
        [paper.clone(), harbour.clone()]
    );
    assert_eq!(
        albums(&search(&tx, "Qqhl Harbour").await),
        vec![harbour.clone()]
    );

    use crate::catalogue_suggest::{parse_suggest_query, suggest_mirror, Kind};
    let typed = parse_suggest_query("q=qqhl").unwrap();
    let suggested: Vec<_> = (suggest_mirror(&tx, &typed).await.unwrap().into_iter())
        .filter(|s| s.kind == Kind::Album)
        .map(|s| (s.title, s.mbid))
        .collect();
    assert_eq!(suggested, [paper.clone(), harbour.clone()]);

    let song = id("Qqhl Harbour", "song").await;
    let query = parse_search_query("q=qqhl&playable=1").unwrap();
    let playable = search_mirror(&tx, &query, Some(&[song])).await.unwrap();
    assert_eq!(albums(&playable), [harbour]);
    a_page_ranks_every_match(&tx).await;
}

async fn a_page_ranks_every_match(tx: &Transaction<'_>) {
    for (name, releases) in [
        ("Zzka Early", 6),
        ("Their Zzka", 60),
        ("Your Zzka", 7),
        ("Zzlo Quen Vart Mibb Tosk", 5),
        ("Zzlo Quen Vart Other", 2000),
        ("Quillon Dawn", 50),
        ("Quillon Dusk", 45),
        ("Late Zzpe Quillon", 25),
    ] {
        seed_group(tx, name, releases).await;
    }
    tx.batch_execute("SELECT public.mb_refresh_search()")
        .await
        .unwrap();
    let (close, loose) = ("Zzlo Quen Vart Mibb Tosk", "Zzlo Quen Vart Other");
    let mut wrong = Vec::new();
    for (case, q, limit, want) in [
        (
            "more releases beat a title that starts with the text",
            "zzka artist:band",
            1,
            vec!["Their Zzka"],
        ),
        (
            "both, best first",
            "zzka artist:band",
            2,
            vec!["Their Zzka", "Zzka Early"],
        ),
        (
            "five words, a page of strict matches: no loose one",
            close,
            1,
            vec![close],
        ),
        (
            "five words, too few strict matches: loose ones too",
            close,
            2,
            vec![loose, close],
        ),
        (
            "a strict match beats loose ones with more releases",
            "zzpe quillon",
            2,
            vec!["Late Zzpe Quillon", "Quillon Dawn"],
        ),
    ] {
        let raw = url::form_urlencoded::Serializer::new(String::new())
            .append_pair("q", q)
            .append_pair("limit", &limit.to_string())
            .finish();
        let query = parse_search_query(&raw).unwrap();
        let found = search_mirror(tx, &query, None).await.unwrap();
        let albums: Vec<_> = found.albums.into_iter().map(|a| a.title).collect();
        let songs: Vec<_> = (found.tracks.into_iter())
            .map(|t| t.title.replace(" Song", ""))
            .collect();
        if albums != want || songs != want {
            wrong.push(format!("{case}: {albums:?} {songs:?}"));
        }
    }
    assert_eq!(wrong, Vec::<String>::new());
}

/// An album of one release is found the ways one of several releases is: by its title and its artist
/// in either order, the artist's last word half typed, and by an `artist:`, `album:`, `label:` or `genre:` tag,
/// each once, and in the window the handler reads with missing music hidden.
#[tokio::test]
async fn an_album_of_one_release_is_found_by_its_artist_too() {
    let mut client = connect().await;
    let tx = client.transaction().await.unwrap();
    tx.batch_execute(
        "INSERT INTO public.mb_artist (mbid, name) VALUES (md5('zqar')::uuid, 'Zqar Hits');
         INSERT INTO public.mb_label (mbid, name) VALUES (md5('zqlabel')::uuid, 'Zqlabel Records');
         INSERT INTO public.mb_genre (mbid, name) VALUES (md5('zqgenre')::uuid, 'zqgenre');
         INSERT INTO public.mb_artist_genre (artist_mbid, genre_mbid) VALUES (md5('zqar')::uuid, md5('zqgenre')::uuid);
         INSERT INTO public.mb_release_group (mbid, name, artist_mbid)
           SELECT md5(t)::uuid, t, md5('zqar')::uuid FROM unnest(ARRAY['Zqworld Vud', 'Zqworld Two']) t;
         INSERT INTO public.mb_release (mbid, artist_mbid, title, year, release_group_mbid)
           SELECT md5(t || n)::uuid, md5('zqar')::uuid, t, 2001, md5(t)::uuid
           FROM unnest(ARRAY['Zqworld Vud', 'Zqworld Two'], ARRAY[1, 2]) v (t, releases),
                generate_series(1, releases) n;
         INSERT INTO public.mb_release_label (release_mbid, label_mbid)
           SELECT mbid, md5('zqlabel')::uuid FROM public.mb_release WHERE artist_mbid = md5('zqar')::uuid;
         SELECT public.mb_refresh_search();",
    )
    .await
    .unwrap();
    let ours = |found: &SearchResults| -> Vec<String> {
        (found.albums.iter())
            .filter(|a| a.title.starts_with("Zqworld"))
            .map(|a| a.title.clone())
            .collect()
    };
    // Each album is found by its own title and artist as the other is; a tag lists just what it names. Once each.
    let (vud, two) = ("Zqworld Vud", "Zqworld Two");
    let mut wrong = Vec::new();
    for (q, want) in [
        ("Zqworld Vud Zqar Hits", vec![vud]),
        ("Zqar Hits Zqworld Vud", vec![vud]),
        ("Zqworld Two Zqar Hits", vec![two]),
        ("Zqar Hits Zqworld Two", vec![two]),
        ("Zqworld Vud Zqar Hi", vec![vud]),
        ("Zqworld Two Zqar Hi", vec![two]),
        ("artist:\"Zqar Hits\"", vec![two, vud]),
        ("zqworld artist:zqar", vec![two, vud]),
        ("album:\"Zqworld Vud\"", vec![vud]),
        ("label:\"Zqlabel Records\"", vec![two, vud]),
        ("genre:zqgenre", vec![two, vud]),
    ] {
        let got = ours(&search(&tx, q).await);
        let mut once = got.clone();
        once.sort();
        once.dedup();
        let fits = match q.contains(':') {
            true => once == want,
            false => want.iter().all(|w| got.contains(&w.to_string())),
        };
        if !fits || once.len() != got.len() {
            wrong.push(format!("{q}: {got:?}"));
        }
    }
    // With missing music hidden the handler reads a wider window, unrestricted, and keeps what plays.
    let query = parse_search_query("q=Zqworld+Vud+Zqar+Hits&playable=1").unwrap();
    let window = SearchQuery {
        limit: PLAYABLE_WINDOW,
        ..query
    };
    let hidden = ours(&search_mirror(&tx, &window, None).await.unwrap());
    if hidden.iter().filter(|t| *t == vud).count() != 1 {
        wrong.push(format!("hidden window: {hidden:?}"));
    }
    assert_eq!(wrong, Vec::<String>::new());
}

/// An album of one release by an artist whose name thirty others share, with a title forty other albums share,
/// is found by its exact title with that name, in either order and with the name half typed, as an album of two
/// releases by the same artist is, and search still answers while the mirror lacks the view of such albums, also
/// when the view goes after search has looked for it. A failure of the search's own still stands then.
#[tokio::test]
async fn an_album_of_one_release_is_found_past_twenty_namesakes() {
    let mut client = connect().await;
    let tx = client.transaction().await.unwrap();
    tx.batch_execute(
        "INSERT INTO public.mb_artist (mbid, name)
           SELECT md5('zqcrowd' || n)::uuid, 'Zqcrowd' FROM generate_series(1, 30) n;
         INSERT INTO public.mb_artist (mbid, name)
           SELECT md5('zqother' || n)::uuid, 'Zqother ' || n FROM generate_series(1, 40) n;
         INSERT INTO public.mb_release_group (mbid, name, artist_mbid)
           SELECT md5('zqother-group' || n)::uuid, 'Zqlone Harbour', md5('zqother' || n)::uuid FROM generate_series(1, 40) n;
         INSERT INTO public.mb_release (mbid, artist_mbid, title, year, release_group_mbid)
           SELECT md5('zqother-release' || n)::uuid, md5('zqother' || n)::uuid, 'Zqlone Harbour', 2001,
                  md5('zqother-group' || n)::uuid FROM generate_series(1, 40) n;
         INSERT INTO public.mb_artist (mbid, name) VALUES (md5('zqcrowd-ours')::uuid, 'Zqcrowd');
         INSERT INTO public.mb_release_group (mbid, name, artist_mbid)
           SELECT md5(t)::uuid, t, md5('zqcrowd-ours')::uuid FROM unnest(ARRAY['Zqlone Harbour', 'Zqpair Harbour']) t;
         INSERT INTO public.mb_release (mbid, artist_mbid, title, year, release_group_mbid)
           SELECT md5(t || n)::uuid, md5('zqcrowd-ours')::uuid, t, 2001, md5(t)::uuid
           FROM unnest(ARRAY['Zqlone Harbour', 'Zqpair Harbour'], ARRAY[1, 2]) v (t, releases),
                generate_series(1, releases) n;
         SELECT public.mb_refresh_search();",
    )
    .await
    .unwrap();
    let mut wrong = Vec::new();
    for title in ["Zqlone Harbour", "Zqpair Harbour"] {
        for q in [
            format!("{title} Zqcrowd"),
            format!("Zqcrowd {title}"),
            format!("{title} Zqcro"),
        ] {
            let found = search(&tx, &q).await;
            let hits = (found.albums.iter())
                .filter(|a| a.title == title && a.artist.as_deref() == Some("Zqcrowd"))
                .count();
            if hits != 1 {
                wrong.push(format!("{q}: {hits}"));
            }
        }
    }
    assert_eq!(wrong, Vec::<String>::new());
    // Before the mirror applies 0117, or once a rollback has dropped its view, search still answers.
    tx.batch_execute("DROP MATERIALIZED VIEW public.mb_search_album_pair")
        .await
        .unwrap();
    let found = search(&tx, "Zqpair Harbour Zqcrowd").await;
    assert!(found.albums.iter().any(|a| a.title == "Zqpair Harbour"));
    // As when a rollback drops the view between the look at the mirror and the album statement.
    let raw = url::form_urlencoded::Serializer::new(String::new())
        .append_pair("q", "Zqpair Harbour Zqcrowd")
        .finish();
    let query = parse_search_query(&raw).unwrap();
    let seen = (Editions::read(&tx).await.unwrap(), Pairs::Read);
    let found = search_as(&tx, &query, None, seen).await.unwrap();
    assert!(found.albums.iter().any(|a| a.title == "Zqpair Harbour"));
    tx.rollback().await.unwrap();

    // The view is gone again, but the album statement times out waiting on another session's lock
    // first. That session lets go as soon as the statement gives up, so a second search would answer.
    // Albums alone, from a view refreshed without reading the locked table.
    let tx = client.transaction().await.unwrap();
    tx.batch_execute("REFRESH MATERIALIZED VIEW public.mb_search_album")
        .await
        .unwrap();
    let query = SearchQuery {
        artists: false,
        tracks: false,
        ..query
    };
    let mut other = connect().await;
    let lock = other.transaction().await.unwrap();
    lock.batch_execute("LOCK TABLE public.mb_release_label IN ACCESS EXCLUSIVE MODE")
        .await
        .unwrap();
    tx.batch_execute(
        "SET LOCAL statement_timeout = 300;
         DROP MATERIALIZED VIEW public.mb_search_album_pair",
    )
    .await
    .unwrap();
    let pid: i32 = tx
        .query_one("SELECT pg_backend_pid()", &[])
        .await
        .unwrap()
        .get(0);
    let seen = (Editions::read(&tx).await.unwrap(), Pairs::Read);
    // Watched from a session of its own: a transaction keeps its first look at pg_stat_activity.
    let watch = connect().await;
    let let_go = async move {
        let waiting = "SELECT query_start::text FROM pg_stat_activity
                       WHERE pid = $1 AND wait_event_type = 'Lock'";
        let mut first: Option<String> = None;
        for _ in 0..3000 {
            let now = watch.query_opt(waiting, &[&pid]).await.unwrap();
            let now = now.map(|row| row.get::<_, String>(0));
            if first.is_some() && now != first {
                return lock.rollback().await.unwrap();
            }
            first = first.or(now);
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
        panic!("the album statement never waited on the lock");
    };
    let (found, ()) = tokio::join!(search_as(&tx, &query, None, seen), let_go);
    assert!(found.is_err());
}

#[tokio::test]
async fn ordinary_album_search_ranks_every_match_before_the_top_twenty() {
    let mut client = connect().await;
    let tx = client.transaction().await.unwrap();
    tx.batch_execute(
        "SET LOCAL pg_trgm.word_similarity_threshold = 0.8;
         CREATE TEMP TABLE album_rank_fixture ON COMMIT DROP AS
         SELECT md5(kind || n)::uuid AS mbid, md5(kind || 'artist' || (n % 41))::uuid AS artist_mbid,
                CASE WHEN kind = 'pair' THEN 'Zzrank Artist' ELSE 'Unrelated Artist' END AS artist,
                CASE WHEN n > 900 THEN prefix || ' Z'
                     ELSE prefix || ' ' || lpad(n::text, 4, '0') ||
                          CASE WHEN kind = 'pair' THEN '' ELSE ' Songs from a Very Long Collection' END
                END AS title,
                CASE WHEN kind = 'view' THEN CASE WHEN n > 900 THEN 2 ELSE 3 END ELSE 1 END AS releases,
                1980 + n % 40 AS year
         FROM (VALUES ('view', 'Zzviewrank'), ('live', 'Zzliverank'), ('pair', 'Zzpairrank')) k(kind, prefix)
         CROSS JOIN generate_series(1, 960) n;
         -- Broad partial words tie on word similarity. A complete word later in
         -- the title or artist can outrank them, even past the old prefix cap.
         INSERT INTO album_rank_fixture
         SELECT md5('music' || n)::uuid, md5('artist music' || n)::uuid,
                CASE WHEN n = 959 THEN 'Mu Mus' ELSE 'Independent Artist' END,
                CASE WHEN n = 960 THEN 'Music Z Mu Mus'
                     WHEN n = 958 THEN 'Music Édition'
                     WHEN n = 957 THEN 'Music Museum'
                     ELSE 'Music Band ' || n || ' From a Long Collection of Studio Recordings and Other Works'
                END, 2, 2001
         FROM generate_series(1, 960) n;
         INSERT INTO public.mb_artist (mbid, name)
           SELECT DISTINCT artist_mbid, artist FROM album_rank_fixture;
         INSERT INTO public.mb_release_group (mbid, name, artist_mbid, type)
           SELECT mbid, title, artist_mbid, 'Album' FROM album_rank_fixture;
         INSERT INTO public.mb_release (mbid, artist_mbid, title, year, release_group_mbid)
           SELECT md5(mbid::text || n)::uuid, artist_mbid, title, year + n - 1, mbid
           FROM album_rank_fixture CROSS JOIN LATERAL generate_series(1, releases) n;
         REFRESH MATERIALIZED VIEW public.mb_search_album;
         -- Model a selective estimate left over from before a bulk import.
         SELECT pg_restore_relation_stats('schemaname', 'public', 'relname', relation,
                                          'relpages', 1, 'reltuples', 1::real)
         FROM unnest(ARRAY['mb_artist', 'mb_release_group', 'mb_release', 'mb_search_album']) relation;
         SELECT pg_restore_attribute_stats('schemaname', 'public', 'relname', 'mb_release',
                                           'attname', 'release_group_mbid', 'inherited', false,
                                           'n_distinct', 1::real);",
    )
    .await
    .unwrap();

    for text in [
        "zzviewrank",
        "zzliverank",
        "zzrank artist zzpairrank",
        "mu",
        "mus",
    ] {
        let expected: Vec<_> = tx
            .query(
                "SELECT mbid::text, title, artist, artist_mbid::text, year::smallint, 'Album'::text
                 FROM album_rank_fixture
                 WHERE lower(title) LIKE $1 || '%'
                    OR (position(' ' in $1) > 0 AND $1 <% (title || ' ' || artist))
                 ORDER BY greatest(similarity(title, $1), similarity(title || ' ' || artist, $1),
                                   0.8 * word_similarity($1, title || ' ' || artist))
                          + CASE WHEN lower(title) LIKE $1 || '%' THEN 0.35 ELSE 0 END
                          + CASE WHEN lower(title) = $1 THEN 0.5 ELSE 0 END
                          + 0.3 * ln(1 + releases) DESC, title, mbid
                 LIMIT 20",
                &[&text],
            )
            .await
            .unwrap()
            .into_iter()
            .map(|r| (r.get(0), r.get(1), r.get(2), r.get(3), r.get(4), r.get(5)))
            .collect();
        assert_eq!(expected.len(), 20, "{text}");
        let raw = url::form_urlencoded::Serializer::new("limit=20&type=album".to_owned())
            .append_pair("q", text)
            .finish();
        let query = parse_search_query(&raw).unwrap();
        tx.batch_execute("SET LOCAL statement_timeout = '2s'")
            .await
            .unwrap();
        let start = std::time::Instant::now();
        let found = search_mirror(&tx, &query, None)
            .await
            .unwrap()
            .albums
            .into_iter()
            .map(|hit| {
                (
                    hit.mbid,
                    hit.title,
                    hit.artist.unwrap(),
                    hit.artist_mbid.unwrap(),
                    hit.year.unwrap(),
                    hit.r#type.unwrap(),
                )
            })
            .collect::<Vec<_>>();
        let elapsed = start.elapsed();
        assert_eq!(found, expected, "{text}");
        assert!(
            elapsed < std::time::Duration::from_secs(2),
            "{text}: {elapsed:?}"
        );
    }
}

#[tokio::test]
async fn unicode_tags_match_independently() {
    let mut client = connect().await;
    let tx = client.transaction().await.unwrap();
    let title = "De\u{301}ja\u{300}zz";
    seed(&tx, &[(title, 0)]).await;
    tx.batch_execute(
        "UPDATE public.mb_artist SET name = 'Café' WHERE mbid IN (SELECT artist FROM album);
        SELECT public.mb_refresh_search();",
    )
    .await
    .unwrap();
    for q in [
        "artist:Café track:Déjàzz",
        "artist:Cafe\u{301} track:De\u{301}ja\u{300}zz",
        "artist:Café track:De\u{301}ja\u{300}zz",
    ] {
        let found = search(&tx, q).await;
        assert_eq!(found.tracks.len(), 1, "{q}");
        assert_eq!(found.tracks[0].title, title);
    }
}

#[tokio::test]
async fn unicode_ties_use_sql_order_before_limit() {
    let mut client = connect().await;
    let tx = client.transaction().await.unwrap();
    let first = "Cafe\u{301}zz";
    seed(&tx, &[("Cafézz", 0), (first, 0)]).await;
    let query = parse_search_query("q=Cafézz&limit=1").unwrap();
    let found = search_mirror(&tx, &query, None).await.unwrap();
    assert_eq!(found.artists[0].name, first);
    assert_eq!(found.albums[0].title, first);
    assert_eq!(found.tracks[0].title, first);
}

#[tokio::test]
async fn unicode_opening_mark_matches_decomposed_titles() {
    let mut client = connect().await;
    let tx = client.transaction().await.unwrap();
    let title = "#Cafe\u{301}zz";
    seed(&tx, &[(title, 0)]).await;
    for q in ["#Cafézz", "Cafézz"] {
        let found = search(&tx, q).await;
        assert_eq!(found.artists[0].name, title);
        assert_eq!(found.albums[0].title, title);
        assert_eq!(found.tracks[0].title, title);
        let query = crate::catalogue_suggest::parse_suggest_query(&format!("q={q}")).unwrap();
        let hits = crate::catalogue_suggest::suggest_mirror(&tx, &query)
            .await
            .unwrap();
        assert_eq!(hits.len(), 3);
        assert!(hits.iter().all(|hit| hit.title == title));
    }
}
