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

    // NFC composes the capital I and dot to İ. Only the lowercase dot stays literal.
    for (typed, expected) in [
        (dotted, set([dotted, "Ipekli"])),
        ("İpekli", set([dotted, "Ipekli"])),
        ("i\u{307}pekli", set([dotted])),
    ] {
        for prefix in ["", "artist:", "album:", "track:"] {
            let q = format!("{prefix}{typed}");
            let found = search(&tx, &q).await;
            assert_eq!(set(found.tracks.iter().map(|t| &*t.title)), expected, "{q}");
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
    seed(&tx, &[("Déjàzz", 0), ("ポケモンzz", 0), ("İzzmir", 0)]).await;
    // Fuzzy matching off, so only what a query spells can be found.
    tx.batch_execute("SET LOCAL pg_trgm.similarity_threshold = 1")
        .await
        .unwrap();

    let mut wrong = Vec::new();
    for (typed, name) in [
        ("Déjàzz", "Déjàzz"),
        ("De\u{301}ja\u{300}zz", "Déjàzz"),
        ("ポケモンzz", "ポケモンzz"),
        ("ホ\u{309a}ケモンzz", "ポケモンzz"),
        ("I\u{307}zzmir", "İzzmir"),
    ] {
        let expected = set([name]);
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
}
