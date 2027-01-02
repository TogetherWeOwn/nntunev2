use super::*;
use crate::listen_history::postgres_tests::{connect, seed_owner};
use tokio_postgres::Client;

fn mbid(n: usize) -> String {
    format!("{n:08x}-0000-4000-8000-000000000000")
}

fn mbids(range: std::ops::Range<usize>) -> Vec<String> {
    range.map(mbid).collect()
}

async fn run(db: &mut Client, user: &str, command: Command<'_>) -> Outcome {
    execute(db, user, 1_000, command).await.unwrap()
}

async fn done(db: &mut Client, user: &str, command: Command<'_>) -> Value {
    match run(db, user, command).await {
        Outcome::Done(body) => body,
        _ => panic!("expected the command to succeed"),
    }
}

fn is(outcome: Outcome, expected: &str) -> bool {
    matches!(
        (outcome, expected),
        (Outcome::NotFound, "not_found")
            | (Outcome::Conflict, "conflict")
            | (Outcome::Invalid(_), "invalid")
            | (Outcome::SignedOut, "signed_out")
    )
}

/// A row as the sign-in handlers store it, and the mark as a browser makes it of the binding that it was given.
async fn sign_in(db: &Client, user: &str, expires_at: i64) -> (String, Vec<u8>) {
    use crate::b64::{decode as b64url_decode, encode as b64url_encode};
    use sha2::{Digest, Sha256};

    let claims = crate::session::SessionClaims {
        session_id: crate::session::new_session_id().unwrap(),
        user_id: user.into(),
        created_at: 1_000,
        issued_at: 1_000,
        expires_at: expires_at as u64,
        rotation_counter: 0,
        dbsc: false,
    };
    db.execute(
        "INSERT INTO public.sessions (id, user_id, created_at, expires_at) VALUES ($1, $2, 1000, $3)",
        &[&claims.session_id, &user, &expires_at],
    )
    .await
    .unwrap();
    let binding = b64url_decode(&crate::handlers::session_binding(&claims)).unwrap();
    let sent = b64url_encode(&Sha256::digest(binding));
    (
        claims.session_id,
        crate::handlers::decode_mark(&sent).unwrap(),
    )
}

fn visibility<'a>(id: &'a str, is_public: bool, session_id: &'a str) -> Command<'a> {
    Command::Patch {
        id,
        name: None,
        description: None,
        is_public: Some(is_public),
        folder_id: None,
        session_id,
    }
}

async fn owners(db: &Client, names: [&str; 2]) -> [String; 2] {
    let row = db.query_one("SELECT gen_random_uuid()::text", &[]).await;
    let token: String = row.unwrap().get(0);
    let owners = names.map(|name| format!("{name}-{token}"));
    for owner in &owners {
        seed_owner(db, owner).await;
    }
    owners
}

fn tracks(playlist: &Value) -> Vec<String> {
    serde_json::from_value(playlist["track_mbids"].clone()).unwrap()
}

async fn member_tracks(db: &Client, user: &str) -> i64 {
    db.query_one(
        "SELECT count(*) FROM member_playlist_tracks t JOIN member_playlists p ON p.id = t.playlist_id WHERE p.user_id = $1",
        &[&user],
    )
    .await
    .unwrap()
    .get(0)
}

fn new_playlist(name: &str, tracks: Vec<String>) -> Command<'_> {
    Command::Create {
        name: name.into(),
        description: String::new(),
        folder_id: None,
        tracks: songs(tracks),
        daylist: None,
    }
}

fn saved_daylist(name: &str, tracks: Vec<String>, slot: &str) -> Command<'static> {
    Command::Create {
        name: name.into(),
        description: String::new(),
        folder_id: None,
        tracks: songs(tracks),
        daylist: Some(slot.into()),
    }
}

fn change<'a>(id: &'a str, name: Option<&str>, is_public: Option<bool>) -> Command<'a> {
    Command::Patch {
        id,
        name: name.map(str::to_owned),
        description: None,
        is_public,
        folder_id: None,
        session_id: "",
    }
}

fn songs(tracks: Vec<String>) -> Vec<NewSong> {
    tracks.into_iter().map(NewSong::from).collect()
}

fn jpeg(side: u8) -> Vec<u8> {
    let mut bytes = vec![
        0xff, 0xd8, 0xff, 0xe0, 0, 16, b'J', b'F', b'I', b'F', 0, 1, 1, 0, 0, 1, 0, 1, 0, 0,
    ];
    bytes.extend([
        0xff, 0xc0, 0, 11, 8, side, 0, side, 0, 1, 1, 0x11, 0, 0xff, 0xd9,
    ]);
    bytes
}

#[test]
fn only_a_512_square_jpeg_is_a_cover() {
    assert!(is_cover(&jpeg(2)));
    assert!(!is_cover(&jpeg(3)));
    assert!(!is_cover(&jpeg(2)[..30]));
    assert!(!is_cover(b"\x89PNG\r\n\x1a\n"));
    let mut big = jpeg(2);
    big.splice(20..20, vec![0; MAX_COVER_BYTES]);
    assert!(!is_cover(&big));
}

#[tokio::test]
async fn rollback_delete_survives_browser_import_retries() {
    let mut db = connect().await;
    let alice = format!("alice-{}", rand::random::<u64>());
    let bob = format!("bob-{}", rand::random::<u64>());
    seed_owner(&db, &alice).await;
    seed_owner(&db, &bob).await;
    let item = |key: &str| ImportRow {
        local_id: key.into(),
        name: "Mix".into(),
        tracks: vec![mbid(1)],
    };
    // The rollback API leaves no track count, so the browser retains its copy.
    let old = done(&mut db, &alice, Command::Import(vec![item("old")])).await;
    let id = old["playlists"][0]["id"].as_str().unwrap();
    db.execute(DELETE, &[&alice, &id]).await.unwrap();
    let retry = || Command::Import(vec![item("old"), item("fresh")]);
    let result = done(&mut db, &alice, retry()).await;
    assert_eq!(
        result["playlists"][0],
        json!({"local_id":"old","deleted":true})
    );
    assert_eq!(result["playlists"][1]["track_count"], 1);
    assert_eq!(done(&mut db, &alice, retry()).await, result);
    assert_eq!(
        done(&mut db, &alice, Command::List).await["playlists"]
            .as_array()
            .unwrap()
            .len(),
        1
    );
    let other = done(&mut db, &bob, Command::Import(vec![item("old")])).await;
    assert_eq!(other["playlists"][0]["track_count"], 1);
}

#[tokio::test]
async fn playlists_keep_their_order_and_stay_with_their_owner() {
    let mut db = connect().await;
    let ids: String = db
        .query_one("SELECT gen_random_uuid()::text", &[])
        .await
        .unwrap()
        .get(0);
    let (alice, bob) = (format!("pl-a-{ids}"), format!("pl-b-{ids}"));
    seed_owner(&db, &alice).await;
    seed_owner(&db, &bob).await;
    let [a, b, c, d] = [mbid(1), mbid(2), mbid(3), mbid(4)];

    let folder = done(&mut db, &alice, Command::CreateFolder("Road".into())).await;
    let folder_id = folder["id"].as_str().unwrap().to_owned();
    let create = Command::Create {
        name: "Mix".into(),
        description: "d".into(),
        folder_id: Some(folder_id.clone()),
        tracks: songs(vec![a.clone(), b.clone(), c.clone(), a.clone()]),
        daylist: None,
    };
    let mix = done(&mut db, &alice, create).await;
    let id = mix["id"].as_str().unwrap().to_owned();
    assert_eq!(
        (mix["track_count"].clone(), mix["is_public"].clone()),
        (3.into(), false.into())
    );
    let create = Command::Create {
        name: "x".into(),
        description: String::new(),
        folder_id: Some(folder_id.clone()),
        tracks: vec![],
        daylist: None,
    };
    assert!(is(run(&mut db, &bob, create).await, "invalid"));

    let (session, _) = sign_in(&db, &alice, 2_000).await;
    let patch = Command::Patch {
        id: &id,
        name: Some("Mix 2".into()),
        description: None,
        is_public: Some(true),
        folder_id: Some(None),
        session_id: &session,
    };
    let patched = done(&mut db, &alice, patch).await;
    assert_eq!(
        (patched["name"].clone(), patched["folder_id"].clone()),
        ("Mix 2".into(), Value::Null)
    );
    done(
        &mut db,
        &alice,
        Command::AddTracks(&id, songs(vec![c.clone(), d.clone()])),
    )
    .await;
    done(&mut db, &alice, Command::RemoveTrack(&id, b.clone())).await;
    let read = done(&mut db, &alice, Command::Read(&id)).await;
    assert_eq!(tracks(&read), [a.clone(), c.clone(), d.clone()]);
    for wrong in [
        vec![a.clone(), c.clone()],
        vec![a.clone(), c.clone(), c.clone()],
        vec![a.clone(), c.clone(), b.clone()],
    ] {
        assert!(is(
            run(&mut db, &alice, Command::Reorder(&id, wrong, None)).await,
            "conflict"
        ));
    }
    done(
        &mut db,
        &alice,
        Command::Reorder(&id, vec![d.clone(), a.clone(), c.clone()], None),
    )
    .await;
    let read = done(&mut db, &alice, Command::Read(&id)).await;
    assert_eq!(tracks(&read), [d.clone(), a.clone(), c.clone()]);

    let copy = done(&mut db, &alice, Command::Duplicate(&id)).await;
    let copy_id = copy["id"].as_str().unwrap().to_owned();
    assert_eq!(
        (copy["name"].clone(), copy["is_public"].clone()),
        ("Mix 2 (copy)".into(), false.into())
    );
    done(&mut db, &alice, Command::RemoveTrack(&copy_id, d.clone())).await;
    assert_eq!(
        tracks(&done(&mut db, &alice, Command::Read(&id)).await).len(),
        3
    );

    let image = jpeg(2);
    let bare = done(&mut db, &alice, Command::Read(&id)).await;
    assert_eq!(
        (bare["cover_url"].clone(), bare["cover_version"].clone()),
        (json!(null), json!(0))
    );
    done(&mut db, &alice, Command::SetCover(&id, image.clone())).await;
    done(&mut db, &alice, Command::SetCover(&copy_id, image.clone())).await;
    let shown = done(&mut db, &alice, Command::Read(&id)).await;
    assert_eq!(shown["cover_url"], format!("/v1/playlist-covers/{id}/1"));
    assert!(
        matches!(run(&mut db, &bob, Command::ReadCover(&id)).await, Outcome::Cover(bytes) if bytes == image)
    );
    assert!(is(
        run(&mut db, &bob, Command::ReadCover(&copy_id)).await,
        "not_found"
    ));
    done(&mut db, &alice, Command::ClearCover(&id)).await;
    // Without a cover there is no address, so only this tells that there has been one.
    let bare = done(&mut db, &alice, Command::List).await["playlists"]
        .as_array()
        .and_then(|rows| rows.iter().find(|row| row["id"] == id.as_str()).cloned())
        .unwrap();
    assert_eq!(
        (bare["cover_url"].clone(), bare["cover_version"].clone()),
        (json!(null), json!(2))
    );
    assert!(is(
        run(&mut db, &bob, Command::ReadCover(&id)).await,
        "not_found"
    ));

    let list = done(&mut db, &bob, Command::List).await;
    assert_eq!(
        (list["playlists"].clone(), list["folders"].clone()),
        (json!([]), json!([]))
    );
    let foreign = [
        Command::Read(&id),
        Command::Patch {
            id: &id,
            name: Some("x".into()),
            description: None,
            is_public: None,
            folder_id: None,
            session_id: "",
        },
        Command::Delete(&id),
        Command::Duplicate(&id),
        Command::AddTracks(&id, songs(vec![a.clone()])),
        Command::RemoveTrack(&id, a.clone()),
        Command::Reorder(&id, vec![d.clone(), a.clone(), c.clone()], None),
        Command::SetCover(&id, image.clone()),
        Command::ClearCover(&id),
        Command::RenameFolder(&folder_id, "x".into()),
        Command::DeleteFolder(&folder_id),
    ];
    for command in foreign {
        assert!(is(run(&mut db, &bob, command).await, "not_found"));
    }
    let public = done(&mut db, &bob, Command::ReadPublic(&id)).await;
    assert_eq!(tracks(&public), [d.clone(), a.clone(), c.clone()]);
    for private in ["folder_id", "user_id", "cover_version"] {
        assert!(public.get(private).is_none());
    }
    assert!(is(
        run(&mut db, &bob, Command::ReadPublic(&copy_id)).await,
        "not_found"
    ));

    let import = || {
        Command::Import(vec![ImportRow {
            local_id: "local-1".into(),
            name: "Old".into(),
            tracks: vec![a.clone(), b.clone(), a.clone()],
        }])
    };
    let first = done(&mut db, &alice, import()).await;
    let again = done(&mut db, &alice, import()).await;
    assert_eq!(first, again);
    assert_eq!(first["playlists"][0]["track_count"], 3);
    let imported = first["playlists"][0]["id"].as_str().unwrap().to_owned();
    let reopened = done(&mut db, &alice, Command::Read(&imported)).await;
    assert_eq!(tracks(&reopened), [a.clone(), b.clone()]);
    assert_eq!(reopened["track_count"], 3);
    let entries = reopened["entries"].as_array().unwrap();
    assert_eq!(entries.len(), 3);
    assert_eq!(entries[0]["track_mbid"], a);
    assert_eq!(entries[1]["track_mbid"], b);
    assert_eq!(entries[2]["track_mbid"], a);
    assert_ne!(entries[0]["id"], entries[2]["id"]);

    let full = new_playlist("Full", mbids(10..10 + MAX_TRACKS));
    let full = done(&mut db, &alice, full).await;
    let full_id = full["id"].as_str().unwrap().to_owned();
    assert!(is(
        run(
            &mut db,
            &alice,
            Command::AddTracks(&full_id, songs(vec![mbid(1)]))
        )
        .await,
        "invalid"
    ));
    assert!(is(
        run(
            &mut db,
            &alice,
            new_playlist("Over", mbids(10..11 + MAX_TRACKS))
        )
        .await,
        "invalid"
    ));
    let mut refused = false;
    for _ in 0..11 {
        if is(
            run(&mut db, &alice, Command::Duplicate(&full_id)).await,
            "invalid",
        ) {
            refused = true;
            break;
        }
    }
    assert!(refused);
    let held = member_tracks(&db, &alice).await;
    assert!(held <= MAX_MEMBER_TRACKS && held > MAX_MEMBER_TRACKS - MAX_TRACKS as i64);
    let before: i64 = db
        .query_one(
            "SELECT count(*) FROM member_playlists WHERE user_id = $1",
            &[&alice],
        )
        .await
        .unwrap()
        .get(0);
    let over = Command::Import(vec![ImportRow {
        local_id: "local-over".into(),
        name: "Over the cap".into(),
        tracks: mbids(0..MAX_TRACKS),
    }]);
    assert!(is(run(&mut db, &alice, over).await, "invalid"));
    assert!(is(
        run(&mut db, &alice, new_playlist("Over", mbids(0..MAX_TRACKS))).await,
        "invalid"
    ));
    let after: i64 = db
        .query_one(
            "SELECT count(*) FROM member_playlists WHERE user_id = $1",
            &[&alice],
        )
        .await
        .unwrap()
        .get(0);
    assert_eq!(before, after);
    assert_eq!(member_tracks(&db, &alice).await, held);
    done(&mut db, &alice, Command::DeleteFolder(&folder_id)).await;
    let moved = done(&mut db, &alice, Command::Read(&copy_id)).await;
    assert_eq!(moved["folder_id"], Value::Null);
    done(&mut db, &alice, Command::Delete(&full_id)).await;
    let left: i64 = db
        .query_one(
            "SELECT count(*) FROM member_playlist_tracks WHERE playlist_id = $1",
            &[&full_id],
        )
        .await
        .unwrap()
        .get(0);
    assert_eq!(left, 0);

    db.execute(
        "DELETE FROM public.users WHERE id = ANY($1)",
        &[&vec![alice.clone(), bob.clone()]],
    )
    .await
    .unwrap();
    let rows: i64 = db
        .query_one("SELECT (SELECT count(*) FROM member_playlists WHERE user_id = $1) + (SELECT count(*) FROM member_playlist_folders WHERE user_id = $1)", &[&alice])
        .await.unwrap().get(0);
    assert_eq!(rows, 0);
}

#[tokio::test]
async fn a_request_sent_again_returns_the_playlist_it_made() {
    let mut db = connect().await;
    let mut other_tab = connect().await;
    let id: String = db
        .query_one("SELECT gen_random_uuid()::text", &[])
        .await
        .unwrap()
        .get(0);
    let (alice, bob) = (format!("pl-once-a-{id}"), format!("pl-once-b-{id}"));
    seed_owner(&db, &alice).await;
    seed_owner(&db, &bob).await;
    let once = |key: u8, command| Command::Once(vec![key; 32], Box::new(command));
    let mix = || new_playlist("Mix", mbids(1..4));

    let made = done(&mut db, &alice, once(1, mix())).await;
    assert_eq!(done(&mut db, &alice, once(1, mix())).await, made);
    let id = made["id"].as_str().unwrap();
    let copy = done(&mut db, &alice, once(2, Command::Duplicate(id))).await;
    assert_eq!(
        done(&mut db, &alice, once(2, Command::Duplicate(id))).await,
        copy
    );
    assert_ne!(copy["id"], made["id"]);

    // Separate requests with the same name, with or without a key, stay separate.
    let mut ids = vec![made["id"].clone(), copy["id"].clone()];
    ids.push(done(&mut db, &alice, once(3, mix())).await["id"].clone());
    ids.push(done(&mut db, &alice, mix()).await["id"].clone());
    ids.push(done(&mut db, &alice, mix()).await["id"].clone());
    // Two tabs or a resend can overlap the first request.
    let (one, two) = tokio::join!(
        done(&mut db, &alice, once(4, mix())),
        done(&mut other_tab, &alice, once(4, mix()))
    );
    assert_eq!(one["id"], two["id"]);
    ids.push(one["id"].clone());
    let list = done(&mut db, &alice, Command::List).await;
    let mut listed: Vec<_> = list["playlists"]
        .as_array()
        .unwrap()
        .iter()
        .map(|row| row["id"].to_string())
        .collect();
    let mut expected: Vec<_> = ids.iter().map(Value::to_string).collect();
    listed.sort();
    expected.sort();
    assert_eq!(listed, expected);

    // The answer survives the source being deleted, and is never another member's playlist.
    done(&mut db, &alice, Command::Delete(id)).await;
    assert_eq!(
        done(&mut db, &alice, once(2, Command::Duplicate(id))).await,
        copy
    );
    assert_ne!(
        done(&mut db, &alice, once(1, mix())).await["id"],
        made["id"]
    );
    let theirs = done(&mut db, &bob, once(2, mix())).await;
    assert_ne!(theirs["id"], copy["id"]);
    assert!(is(
        run(&mut db, &bob, once(5, Command::Duplicate(id))).await,
        "not_found"
    ));
}

#[tokio::test]
async fn recommendation_artists_come_from_the_mirror_by_how_often_they_appear() {
    let db = connect().await;
    let ids: Vec<String> = db
        .query(
            "SELECT gen_random_uuid()::text FROM generate_series(1, 8)",
            &[],
        )
        .await
        .unwrap()
        .iter()
        .map(|row| row.get(0))
        .collect();
    let [x, y, rx, ry, rv, one, two, three] = <[String; 8]>::try_from(ids).unwrap();
    let various = "89ad4ac3-39f7-470e-963a-56509c546377";
    db.batch_execute(&format!(
        "INSERT INTO mb_artist (mbid, name) VALUES ('{x}', 'X'), ('{y}', 'Y'), ('{various}', 'Various Artists') ON CONFLICT DO NOTHING;
         INSERT INTO mb_release (mbid, title, artist_mbid) VALUES ('{rx}', 'RX', '{x}'), ('{ry}', 'RY', '{y}'), ('{rv}', 'RV', '{various}');
         INSERT INTO mb_recording (mbid, title) VALUES ('{one}', '1'), ('{two}', '2'), ('{three}', '3');
         INSERT INTO mb_track (release_mbid, recording_mbid, medium_no, track_no) VALUES
           ('{rx}', '{one}', 1, 1), ('{rx}', '{two}', 1, 2), ('{ry}', '{three}', 1, 1),
           ('{rv}', '{one}', 1, 1), ('{rv}', '{two}', 1, 2), ('{rv}', '{three}', 1, 3);"
    ))
    .await
    .unwrap();
    let found =
        crate::catalogue_detail::playlist_artists(&db, &[one, two, three, mbid(0xdead)]).await;
    db.batch_execute(&format!(
        "DELETE FROM mb_artist WHERE mbid IN ('{x}', '{y}'); DELETE FROM mb_release WHERE mbid IN ('{rx}', '{ry}', '{rv}');
         DELETE FROM mb_recording WHERE mbid IN (SELECT recording_mbid FROM mb_track WHERE release_mbid IN ('{rx}', '{ry}', '{rv}'));"
    ))
    .await
    .unwrap();
    assert_eq!(found.unwrap(), [x, y]);
}

#[tokio::test]
async fn search_lists_only_public_playlists_without_their_owner() {
    let mut db = connect().await;
    let token: String = db
        .query_one("SELECT replace(gen_random_uuid()::text, '-', '')", &[])
        .await
        .unwrap()
        .get(0);
    let (alice, bob) = (format!("pl-s-{token}"), format!("pl-t-{token}"));
    seed_owner(&db, &alice).await;
    seed_owner(&db, &bob).await;
    let find = |words: &[&str], limit| Command::SearchPublic {
        words: words.iter().map(|w| (*w).to_owned()).collect(),
        phrase: words.join(" "),
        limit,
    };
    let (session, _) = sign_in(&db, &alice, 2_000).await;
    let accent = format!("accent{}", &token[..16]);
    for title in ["Café", "Cafe\u{301}", "Café Noir"] {
        let name = format!("{title} {accent}");
        let made = done(&mut db, &alice, new_playlist(&name, mbids(1..3))).await;
        done(
            &mut db,
            &alice,
            visibility(made["id"].as_str().unwrap(), true, &session),
        )
        .await;
    }
    for title in ["Café", "Cafe\u{301}"] {
        let query = format!("q={title} {accent}");
        let found = done(
            &mut db,
            &bob,
            crate::handlers::member_playlists_http::search_command(&query).unwrap(),
        )
        .await;
        let names: Vec<_> = found
            .as_array()
            .unwrap()
            .iter()
            .map(|row| row["name"].as_str().unwrap())
            .collect();
        assert_eq!(names.len(), 3);
        for saved in ["Café", "Cafe\u{301}", "Café Noir"] {
            assert!(names.contains(&format!("{saved} {accent}").as_str()));
        }
    }
    let mut ids = Vec::new();
    for (name, public) in [
        (format!("Late {token} drive"), true),
        (format!("{token} night"), true),
        (format!("Hidden {token}"), false),
    ] {
        let made = done(&mut db, &alice, new_playlist(&name, mbids(1..3))).await;
        let id = made["id"].as_str().unwrap().to_owned();
        done(&mut db, &alice, visibility(&id, public, &session)).await;
        ids.push(id);
    }
    let found = done(&mut db, &bob, find(&[&token], 10)).await;
    let rows = found.as_array().unwrap();
    let listed: Vec<_> = rows.iter().map(|r| r["id"].as_str().unwrap()).collect();
    assert_eq!(listed, [ids[1].as_str(), ids[0].as_str()]);
    assert_eq!(rows[0]["track_count"], 2);
    assert!(rows[0].get("user_id").is_none() && rows[0].get("folder_id").is_none());
    let both = [token.as_str(), "drive"];
    assert_eq!(
        done(&mut db, &bob, find(&both, 10))
            .await
            .as_array()
            .unwrap()
            .len(),
        1
    );
    assert_eq!(
        done(&mut db, &bob, find(&[&token], 1))
            .await
            .as_array()
            .unwrap()
            .len(),
        1
    );
    assert!(done(&mut db, &bob, find(&["nomatch", &token], 10))
        .await
        .as_array()
        .unwrap()
        .is_empty());
    db.execute(
        "UPDATE users SET deleting_at = now() WHERE id = $1",
        &[&alice],
    )
    .await
    .unwrap();
    assert!(done(&mut db, &bob, find(&[&token], 10))
        .await
        .as_array()
        .unwrap()
        .is_empty());
}

#[tokio::test]
async fn a_daylist_is_saved_once_for_each_part_of_a_day() {
    const EVENING: &str = "2026-12-22-evening";
    let mut db = connect().await;
    let mut other_tab = connect().await;
    let id: String = db
        .query_one("SELECT gen_random_uuid()::text", &[])
        .await
        .unwrap()
        .get(0);
    let (alice, bob) = (format!("pl-day-a-{id}"), format!("pl-day-b-{id}"));
    seed_owner(&db, &alice).await;
    seed_owner(&db, &bob).await;
    let names = |list: &Value| -> Vec<(String, Value)> {
        let rows = list["playlists"].as_array().unwrap().iter();
        let row = |row: &Value| {
            (
                row["name"].as_str().unwrap().to_owned(),
                row["daylist"].clone(),
            )
        };
        let mut found: Vec<_> = rows.map(row).collect();
        found.sort_by_key(|(name, daylist)| (name.clone(), daylist.to_string()));
        found
    };

    // Two tabs save the same Daylist at once.
    let songs = vec![mbid(3), mbid(1), mbid(2)];
    let save = || saved_daylist("Evening", songs.clone(), EVENING);
    let (first, second) = tokio::join!(
        done(&mut db, &alice, save()),
        done(&mut other_tab, &alice, save())
    );
    assert_eq!(first, second);
    assert_eq!(first["daylist"], EVENING);
    let id = first["id"].as_str().unwrap().to_owned();
    let read = done(&mut db, &alice, Command::Read(&id)).await;
    assert_eq!(tracks(&read), songs);

    // The member's edits stay when the Daylist, by now with other songs, is saved again.
    done(&mut db, &alice, change(&id, Some("Mine"), None)).await;
    done(&mut db, &alice, Command::RemoveTrack(&id, mbid(1))).await;
    let again = saved_daylist("Evening", mbids(5..9), EVENING);
    let again = done(&mut db, &alice, again).await;
    assert_eq!(
        (&again["id"], &again["name"]),
        (&first["id"], &"Mine".into())
    );
    let read = done(&mut db, &alice, Command::Read(&id)).await;
    assert_eq!(tracks(&read), [mbid(3), mbid(2)]);
    assert_eq!(read["daylist"], EVENING);

    // Another part of the day, a copy, a playlist with the same name and songs, and another member's are new.
    for command in [
        saved_daylist("Night", mbids(1..4), "2026-12-22-night"),
        Command::Duplicate(&id),
        new_playlist("Mine", vec![mbid(3), mbid(2)]),
    ] {
        done(&mut db, &alice, command).await;
    }
    done(&mut db, &bob, save()).await;
    let copy = "Mine (copy)".to_owned();
    assert_eq!(
        names(&done(&mut db, &alice, Command::List).await),
        [
            ("Mine".to_owned(), EVENING.into()),
            ("Mine".to_owned(), Value::Null),
            (copy, Value::Null),
            ("Night".to_owned(), "2026-12-22-night".into()),
        ]
    );
    let theirs = done(&mut db, &bob, Command::List).await;
    assert_eq!(names(&theirs), [("Evening".to_owned(), EVENING.into())]);

    // Whoever opens it is not told where it came from.
    let (session, _) = sign_in(&db, &alice, 4_000_000_000).await;
    done(&mut db, &alice, visibility(&id, true, &session)).await;
    let shared = done(&mut db, &bob, Command::ReadPublic(&id)).await;
    assert_eq!(shared.get("daylist"), None);
    let query = Command::SearchPublic {
        words: vec!["mine".into()],
        phrase: "mine".into(),
        limit: 25,
    };
    let found = done(&mut db, &bob, query).await;
    let found = found.as_array().unwrap();
    assert!(!found.is_empty());
    assert!(found.iter().all(|row| row.get("daylist").is_none()));

    // Deleting it lets the member save that Daylist again.
    done(&mut db, &alice, Command::Delete(&id)).await;
    let fresh = done(&mut db, &alice, save()).await;
    assert_ne!(fresh["id"], first["id"]);
    assert_eq!(fresh["track_count"], 3);
}

#[tokio::test]
async fn a_deleting_account_writes_no_playlist() {
    let mut db = connect().await;
    let id: String = db
        .query_one("SELECT gen_random_uuid()::text", &[])
        .await
        .unwrap()
        .get(0);
    let owner = format!("pl-del-{id}");
    seed_owner(&db, &owner).await;
    done(&mut db, &owner, new_playlist("Kept", mbids(1..3))).await;
    db.execute(
        "UPDATE users SET deleting_at = now() WHERE id = $1",
        &[&owner],
    )
    .await
    .unwrap();
    assert!(is(
        run(&mut db, &owner, new_playlist("Late", mbids(1..3))).await,
        "not_found"
    ));
    let names: Vec<String> = db
        .query(
            "SELECT name FROM member_playlists WHERE user_id = $1",
            &[&owner],
        )
        .await
        .unwrap()
        .iter()
        .map(|row| row.get(0))
        .collect();
    assert_eq!(names, ["Kept"]);
}

#[tokio::test]
async fn an_imported_playlist_keeps_repeats_editions_and_unmatched_rows_in_place() {
    let mut db = connect().await;
    let id: String = db
        .query_one("SELECT gen_random_uuid()::text", &[])
        .await
        .unwrap()
        .get(0);
    let (alice, bob) = (format!("pl-i-{id}"), format!("pl-j-{id}"));
    seed_owner(&db, &alice).await;
    seed_owner(&db, &bob).await;
    let [a, b, c, original, remaster] = [mbid(1), mbid(2), mbid(3), mbid(8), mbid(9)];
    let song = |track: &str, release: &str| ExportRow::Song {
        track_mbid: track.into(),
        release_mbid: release.into(),
        place: None,
    };
    let rows = vec![
        song(&a, &original),
        song(&b, &original),
        ExportRow::Unmatched {
            title: "Home demo".into(),
            artist: "Someone".into(),
            album: String::new(),
        },
        song(&a, &original),
        song(&a, &remaster),
    ];
    let import = || Command::ImportExport {
        key: "export:1".into(),
        name: "Road".into(),
        rows: rows.clone(),
    };
    let shape = |playlist: &Value| -> Vec<(String, String)> {
        let text = |row: &Value, key: &str| row[key].as_str().unwrap_or("-").to_owned();
        let entries = playlist["entries"].as_array().unwrap();
        (entries.iter())
            .map(|e| match e["track_mbid"].as_str() {
                Some(track) => (track.to_owned(), text(e, "release_mbid")),
                None => (text(e, "title"), text(e, "artist")),
            })
            .collect()
    };
    let pair = |x: &str, y: &str| (x.to_owned(), y.to_owned());
    let whole = [
        pair(&a, &original),
        pair(&b, &original),
        pair("Home demo", "Someone"),
        pair(&a, &original),
        pair(&a, &remaster),
    ];

    let first = done(&mut db, &alice, import()).await;
    assert_eq!(first["created"], true);
    let list = first["id"].as_str().unwrap().to_owned();
    let again = done(&mut db, &alice, import()).await;
    assert_eq!(again, json!({"id": list, "created": false}));
    let found = done(&mut db, &alice, Command::Exported("export:1".into())).await;
    assert_eq!(found["id"], list);
    let theirs = done(&mut db, &bob, Command::Exported("export:1".into())).await;
    assert_eq!(theirs["id"], Value::Null);
    assert!(is(
        run(&mut db, &bob, Command::Read(&list)).await,
        "not_found"
    ));

    let read = done(&mut db, &alice, Command::Read(&list)).await;
    assert_eq!(
        (shape(&read), &read["track_count"]),
        (whole.to_vec(), &5.into())
    );
    assert_eq!(tracks(&read), [a.clone(), b.clone()]);

    let copy = done(&mut db, &alice, Command::Duplicate(&list)).await;
    let copy = copy["id"].as_str().unwrap().to_owned();
    assert_eq!(
        shape(&done(&mut db, &alice, Command::Read(&copy)).await),
        whole
    );

    let ids: Vec<String> = (read["entries"].as_array().unwrap().iter())
        .map(|e| e["id"].as_str().unwrap().to_owned())
        .collect();
    let mut order = ids.clone();
    order.rotate_left(2);
    let short = order[1..].to_vec();
    assert!(is(
        run(&mut db, &alice, Command::Reorder(&list, short, None)).await,
        "conflict"
    ));
    done(&mut db, &alice, Command::Reorder(&list, order, None)).await;
    // Only the repeat goes, not every row of its recording.
    done(&mut db, &alice, Command::RemoveTrack(&list, ids[3].clone())).await;
    done(
        &mut db,
        &alice,
        Command::AddTracks(&list, songs(vec![a.clone(), c.clone()])),
    )
    .await;
    let read = done(&mut db, &alice, Command::Read(&list)).await;
    assert_eq!(
        shape(&read),
        [
            pair("Home demo", "Someone"),
            pair(&a, &remaster),
            pair(&a, &original),
            pair(&b, &original),
            pair(&c, "-"),
        ]
    );

    // An older build numbers only first copies, so its reorder can give one the
    // position of a repeat. The first copy reads first, whatever id the slot drew.
    for low in ["00000000", "ffffffff"] {
        db.execute(
            "UPDATE public.member_playlist_slots SET id = $3 || substr(id, 9) \
             WHERE playlist_id = $1 AND release_mbid = $2",
            &[&list, &remaster, &low],
        )
        .await
        .unwrap();
        db.execute(
            "UPDATE public.member_playlist_tracks SET position = 2 \
             WHERE playlist_id = $1 AND track_mbid = $2",
            &[&list, &b],
        )
        .await
        .unwrap();
        let tied = done(&mut db, &alice, Command::Read(&list)).await;
        assert_eq!(
            shape(&tied)[1..3],
            [pair(&b, &original), pair(&a, &remaster)]
        );
    }

    let exported = db
        .query(crate::preference_rows::export_saved_statement(), &[&alice])
        .await
        .unwrap();
    let mut sizes: Vec<usize> = (exported.iter())
        .map(|row| row.get::<_, String>("track_ids").split('\u{1f}').count())
        .collect();
    sizes.sort_unstable();
    assert_eq!(sizes, [5, 5]);
    db.execute(
        "DELETE FROM public.users WHERE id = ANY($1)",
        &[&vec![alice, bob]],
    )
    .await
    .unwrap();
}

#[tokio::test]
async fn an_export_row_is_matched_only_when_one_edition_carries_its_names() {
    use crate::playlist_import::{choices, on_releases, Match, Names, Row};
    let db = connect().await;
    let ids: Vec<String> = db
        .query(
            "SELECT gen_random_uuid()::text FROM generate_series(1, 13)",
            &[],
        )
        .await
        .unwrap()
        .iter()
        .map(|row| row.get(0))
        .collect();
    let [artist, night, early, late, first, pressing, remaster, clean, explicit, tide, shore, dawn, dusk] =
        <[String; 13]>::try_from(ids).unwrap();
    let name = format!("Quartet {}", &artist[..8]);
    // Night: one album, two pressings and a 2021 remaster. Early and Late: an album sold clean and explicit.
    db.batch_execute(&format!(
        "INSERT INTO mb_artist (mbid, name) VALUES ('{artist}', '{name}');
         INSERT INTO mb_release_group (mbid, artist_mbid, name, type) VALUES
           ('{night}', '{artist}', 'Night', 'Album'), ('{early}', '{artist}', 'Early', 'Album'),
           ('{late}', '{artist}', 'Late', 'Album');
         INSERT INTO mb_release (mbid, title, artist_mbid, release_group_mbid, year) VALUES
           ('{first}', 'Night', '{artist}', '{night}', 2001), ('{pressing}', 'Night', '{artist}', '{night}', 2001),
           ('{remaster}', 'Night (2021 Remaster)', '{artist}', '{night}', 2021),
           ('{clean}', 'Early', '{artist}', '{early}', 2005), ('{explicit}', 'Early', '{artist}', '{early}', 2005);
         INSERT INTO mb_recording (mbid, title, duration_ms) VALUES ('{tide}', 'Tide', 1000), ('{shore}', 'Shore', 1000),
           ('{dawn}', 'Dawn', 1000), ('{dusk}', 'Dawn', 1000);
         INSERT INTO mb_track (release_mbid, recording_mbid, medium_no, track_no) VALUES
           ('{first}', '{tide}', 1, 1), ('{first}', '{shore}', 1, 2),
           ('{pressing}', '{tide}', 1, 1), ('{pressing}', '{shore}', 1, 2),
           ('{remaster}', '{tide}', 1, 1), ('{remaster}', '{shore}', 1, 2),
           ('{clean}', '{dawn}', 1, 1), ('{explicit}', '{dusk}', 1, 1);"
    ))
    .await
    .unwrap();
    let names = |title: &str, artist: &str, album: &str| Names {
        title: title.into(),
        artist: artist.into(),
        album: album.into(),
    };
    let found = choices(
        &db,
        &[
            names("Tide", &name, "Night"),
            names("TIDE!", &name.to_uppercase(), "Night (2021 Remaster)"),
            names("Dawn", &name, "Early"),
            names("Tide (feat. Nobody)", &name, "Night"),
            names("Tide", &name, "Best Of"),
            names("Tide", "Quartet", "Night"),
            names("", "", ""),
        ],
    )
    .await;
    let known = on_releases(&db, &[(tide.clone(), remaster.clone(), None)]).await;
    let unknown = on_releases(&db, &[(tide.clone(), clean.clone(), None)]).await;
    db.batch_execute(&format!(
        "DELETE FROM mb_release WHERE artist_mbid = '{artist}'; DELETE FROM mb_release_group WHERE artist_mbid = '{artist}';
         DELETE FROM mb_artist WHERE mbid = '{artist}';
         DELETE FROM mb_recording WHERE mbid IN ('{tide}', '{shore}', '{dawn}', '{dusk}');"
    ))
    .await
    .unwrap();
    let rows: Vec<Row> = found.unwrap().into_iter().map(Row::from).collect();
    let releases = |row: &Row| -> Vec<String> {
        (row.choices.iter())
            .map(|choice| choice.release_mbid.clone())
            .collect()
    };
    let (lead, next) = if first < pressing {
        (first, pressing)
    } else {
        (pressing, first)
    };
    let kinds: Vec<Match> = rows.iter().map(|row| row.r#match).collect();
    use Match::{Matched, NotFound, Uncertain};
    // The two pressings of Night are alike in every name and position, so neither is picked.
    assert_eq!(
        kinds,
        [Uncertain, Matched, Uncertain, Uncertain, Uncertain, NotFound, NotFound]
    );
    assert_eq!(releases(&rows[0]), [lead.clone(), next.clone()]);
    assert_eq!(releases(&rows[1]), std::slice::from_ref(&remaster));
    let pair: std::collections::HashSet<_> = (rows[2].choices.iter())
        .map(|choice| (choice.track_mbid.clone(), choice.release_mbid.clone()))
        .collect();
    assert_eq!(pair, [(dawn, clean), (dusk, explicit)].into());
    assert_eq!(
        releases(&rows[3]),
        [lead.clone(), next.clone(), remaster.clone()]
    );
    assert_eq!(releases(&rows[4]), [lead, next, remaster]);
    assert!(known.unwrap() && !unknown.unwrap());
}

#[tokio::test]
async fn an_export_row_keeps_the_edition_it_names_and_leaves_lookalike_editions_to_the_member() {
    use crate::playlist_import::{choices, Match, Names, Row};
    let db = connect().await;
    let mut ids: Vec<String> = db
        .query(
            "SELECT gen_random_uuid()::text FROM generate_series(1, 13)",
            &[],
        )
        .await
        .unwrap()
        .iter()
        .map(|row| row.get(0))
        .collect();
    // Each named second sorts after its first, so a wrong pick of the first shows.
    ids[2..4].sort();
    ids[4..6].sort();
    ids[6..8].sort();
    ids[8..10].sort();
    let [artist, group, one_disc, two_discs, plain, anniversary, pair_one, pair_two, year_one, year_two, intro, outro, bridge] =
        <[String; 13]>::try_from(ids).unwrap();
    let name = format!("River {}", &artist[..8]);
    // One group, all 2020 unless noted. Intro twice on one disc, or once on each of two discs;
    // the same one-disc layout under two titles; two "Pair" editions that split their discs
    // differently; and two "Years" editions that differ only by year.
    db.batch_execute(&format!(
        "INSERT INTO mb_artist (mbid, name) VALUES ('{artist}', '{name}');
         INSERT INTO mb_release_group (mbid, artist_mbid, name, type) VALUES ('{group}', '{artist}', 'Edition', 'Album');
         INSERT INTO mb_release (mbid, title, artist_mbid, release_group_mbid, year) VALUES
           ('{one_disc}', 'Edition 1', '{artist}', '{group}', 2020), ('{two_discs}', 'Edition 2', '{artist}', '{group}', 2020),
           ('{plain}', 'Sky', '{artist}', '{group}', 2020), ('{anniversary}', 'Sky (Anniversary)', '{artist}', '{group}', 2020),
           ('{pair_one}', 'Pair', '{artist}', '{group}', 2020), ('{pair_two}', 'Pair', '{artist}', '{group}', 2020),
           ('{year_one}', 'Years', '{artist}', '{group}', 2020), ('{year_two}', 'Years', '{artist}', '{group}', 2021);
         INSERT INTO mb_recording (mbid, title, duration_ms) VALUES ('{intro}', 'Intro', 9000), ('{outro}', 'Outro', 9000),
           ('{bridge}', 'Bridge', 9000);
         INSERT INTO mb_track (release_mbid, recording_mbid, medium_no, track_no) VALUES
           ('{one_disc}', '{intro}', 1, 1), ('{one_disc}', '{intro}', 1, 2),
           ('{two_discs}', '{intro}', 1, 1), ('{two_discs}', '{intro}', 2, 1),
           ('{plain}', '{outro}', 1, 1), ('{anniversary}', '{outro}', 1, 1),
           ('{pair_one}', '{intro}', 1, 1), ('{pair_one}', '{bridge}', 1, 2),
           ('{pair_two}', '{intro}', 1, 1), ('{pair_two}', '{bridge}', 2, 1),
           ('{year_one}', '{intro}', 1, 1), ('{year_two}', '{intro}', 1, 1);"
    ))
    .await
    .unwrap();
    let names = |title: &str, album: &str| Names {
        title: title.into(),
        artist: name.clone(),
        album: album.into(),
    };
    let found = choices(
        &db,
        &[
            names("Intro", "Edition 2"),
            names("Intro", "Edition 1"),
            names("Outro", "Sky (Anniversary)"),
            names("Outro", "Sky (Live)"),
            names("Intro", "Pair"),
            names("Intro", "Years"),
        ],
    )
    .await;
    db.batch_execute(&format!(
        "DELETE FROM mb_release WHERE artist_mbid = '{artist}'; DELETE FROM mb_release_group WHERE artist_mbid = '{artist}';
         DELETE FROM mb_artist WHERE mbid = '{artist}'; DELETE FROM mb_recording WHERE mbid IN ('{intro}', '{outro}', '{bridge}');"
    ))
    .await
    .unwrap();
    let rows: Vec<Row> = found.unwrap().into_iter().map(Row::from).collect();
    let shown = |row: &Row| -> Vec<(String, String)> {
        (row.choices.iter())
            .map(|choice| (choice.album.clone(), choice.release_mbid.clone()))
            .collect()
    };
    let pick = |album: &str, release: &String| (album.to_owned(), release.clone());
    use Match::{Matched, Uncertain};
    let kinds: Vec<Match> = rows.iter().map(|row| row.r#match).collect();
    assert_eq!(
        kinds,
        [Uncertain, Uncertain, Matched, Uncertain, Uncertain, Uncertain]
    );
    // Each edition lists Intro twice, and the file does not say which: one choice per place.
    let places = |row: &Row| -> Vec<(String, Option<(i16, i16)>)> {
        (row.choices.iter())
            .map(|c| {
                (
                    c.release_mbid.clone(),
                    c.place.map(|p| (p.medium_no, p.track_no)),
                )
            })
            .collect()
    };
    assert_eq!(
        places(&rows[0]),
        [
            (two_discs.clone(), Some((1, 1))),
            (two_discs.clone(), Some((2, 1)))
        ]
    );
    assert_eq!(
        places(&rows[1]),
        [
            (one_disc.clone(), Some((1, 1))),
            (one_disc.clone(), Some((1, 2)))
        ]
    );
    assert_eq!(shown(&rows[2]), [pick("Sky (Anniversary)", &anniversary)]);
    let mut sky = shown(&rows[3]);
    sky.sort();
    assert_eq!(
        sky,
        [pick("Sky", &plain), pick("Sky (Anniversary)", &anniversary)]
    );
    let discs: Vec<(String, i32)> = (rows[4].choices.iter())
        .map(|choice| (choice.release_mbid.clone(), choice.disc_count))
        .collect();
    assert_eq!(discs, [(pair_one, 1), (pair_two, 2)]);
    assert_eq!(
        shown(&rows[5]),
        [pick("Years", &year_one), pick("Years", &year_two)]
    );
}

#[tokio::test]
async fn releases_alike_in_every_listed_name_and_position_stay_separate_choices() {
    use crate::playlist_import::{choices, Match, Names, Row};
    let db = connect().await;
    let ids: Vec<String> = db
        .query(
            "SELECT gen_random_uuid()::text FROM generate_series(1, 4)",
            &[],
        )
        .await
        .unwrap()
        .iter()
        .map(|row| row.get(0))
        .collect();
    let [artist, group, song, solo] = <[String; 4]>::try_from(ids).unwrap();
    // Two pressings alike in title, year, layout and recording, inserted high ID first, so
    // neither insert order nor ID order can pick one; and a single that only one release carries.
    let (low, high) = (format!("0{}", &artist[1..]), format!("f{}", &artist[1..]));
    let name = format!("Twin {}", &artist[..8]);
    db.batch_execute(&format!(
        "INSERT INTO mb_artist (mbid, name) VALUES ('{artist}', '{name}');
         INSERT INTO mb_release_group (mbid, artist_mbid, name, type) VALUES ('{group}', '{artist}', 'Twin', 'Album');
         INSERT INTO mb_release (mbid, title, artist_mbid, release_group_mbid, year) VALUES
           ('{high}', 'Twin', '{artist}', '{group}', 2019), ('{low}', 'Twin', '{artist}', '{group}', 2019),
           ('{solo}', 'Twin (Single)', '{artist}', '{group}', 2019);
         UPDATE mb_release SET disambiguation='Clean version' WHERE mbid='{low}';
         UPDATE mb_release SET disambiguation='explicit' WHERE mbid='{high}';
         INSERT INTO mb_release_info (release_mbid, country) VALUES ('{high}', 'US'), ('{low}', 'GB');
         INSERT INTO mb_recording (mbid, title, duration_ms) VALUES ('{song}', 'Song', 9000);
         INSERT INTO mb_track (release_mbid, recording_mbid, medium_no, track_no) VALUES
           ('{high}', '{song}', 1, 1), ('{low}', '{song}', 1, 1), ('{solo}', '{song}', 1, 1);"
    ))
    .await
    .unwrap();
    let names = |album: &str| Names {
        title: "Song".into(),
        artist: name.clone(),
        album: album.into(),
    };
    let found = choices(&db, &[names("Twin"), names("Twin (Single)")]).await;
    db.batch_execute(&format!(
        "DELETE FROM mb_release_info WHERE release_mbid IN ('{low}', '{high}');
         DELETE FROM mb_release WHERE artist_mbid = '{artist}'; DELETE FROM mb_release_group WHERE artist_mbid = '{artist}';
         DELETE FROM mb_artist WHERE mbid = '{artist}'; DELETE FROM mb_recording WHERE mbid = '{song}';"
    ))
    .await
    .unwrap();
    let rows: Vec<Row> = found.unwrap().into_iter().map(Row::from).collect();
    let shown: Vec<(String, Option<String>)> = (rows[0].choices.iter())
        .map(|choice| (choice.release_mbid.clone(), choice.country.clone()))
        .collect();
    assert_eq!(rows[0].r#match, Match::Uncertain);
    assert_eq!(shown, [(low, Some("GB".into())), (high, Some("US".into()))]);
    assert_eq!(rows[1].r#match, Match::Matched);
    assert_eq!(rows[1].choices[0].release_mbid, solo);
    // All three share a recording. Only two pressings identify their cut.
    assert_eq!(rows[0].choices[0].edition_label.as_deref(), Some("clean"));
    assert_eq!(
        rows[0].choices[1].edition_label.as_deref(),
        Some("explicit")
    );
    assert_eq!(rows[1].choices[0].edition_label, None);
}

#[tokio::test]
async fn an_imported_row_keeps_the_place_it_chose_through_edits_and_copies() {
    let mut db = connect().await;
    let id: String = db
        .query_one("SELECT gen_random_uuid()::text", &[])
        .await
        .unwrap()
        .get(0);
    let alice = format!("pl-p-{id}");
    seed_owner(&db, &alice).await;
    let [creek, night, reprise] = [mbid(21), mbid(22), mbid(23)];
    let at = |medium_no, track_no| {
        Some(Place {
            medium_no,
            track_no,
        })
    };
    let song = |track: &str, place| ExportRow::Song {
        track_mbid: track.into(),
        release_mbid: reprise.clone(),
        place,
    };
    // The release lists Creek at 1.1 and 1.3; the member chose a different place on each row.
    let rows = vec![
        song(&creek, at(1, 1)),
        song(&night, None),
        song(&creek, at(1, 3)),
    ];
    let made = done(
        &mut db,
        &alice,
        Command::ImportExport {
            key: "export:place".into(),
            name: "Reprise".into(),
            rows,
        },
    )
    .await;
    let list = made["id"].as_str().unwrap().to_owned();
    let shape = |playlist: &Value| -> Vec<(String, Value)> {
        (playlist["entries"].as_array().unwrap().iter())
            .map(|e| {
                (
                    e["track_mbid"].as_str().unwrap_or("-").to_owned(),
                    e["place"].clone(),
                )
            })
            .collect()
    };
    let place =
        |medium_no: i16, track_no: i16| json!({"medium_no": medium_no, "track_no": track_no});
    let read = done(&mut db, &alice, Command::Read(&list)).await;
    let whole = vec![
        (creek.clone(), place(1, 1)),
        (night.clone(), Value::Null),
        (creek.clone(), place(1, 3)),
    ];
    assert_eq!(shape(&read), whole);

    let copy = done(&mut db, &alice, Command::Duplicate(&list)).await;
    let copy = copy["id"].as_str().unwrap().to_owned();
    assert_eq!(
        shape(&done(&mut db, &alice, Command::Read(&copy)).await),
        whole
    );

    // A place moves with its row and stays when another row of its recording goes.
    let ids: Vec<String> = (read["entries"].as_array().unwrap().iter())
        .map(|e| e["id"].as_str().unwrap().to_owned())
        .collect();
    let order = vec![ids[2].clone(), ids[1].clone(), ids[0].clone()];
    done(&mut db, &alice, Command::Reorder(&list, order, None)).await;
    done(&mut db, &alice, Command::RemoveTrack(&list, ids[0].clone())).await;
    // An ordinary add names neither an edition nor a place.
    done(
        &mut db,
        &alice,
        Command::AddTracks(&list, songs(vec![mbid(24)])),
    )
    .await;
    // A row an older build saved, without a place, reads as it was stored.
    db.execute(
        "INSERT INTO member_playlist_slots (playlist_id, track_mbid, release_mbid, position, added_at) \
         VALUES ($1, $2, $3, 9, 0)",
        &[&list, &creek, &reprise],
    )
    .await
    .unwrap();
    let read = done(&mut db, &alice, Command::Read(&list)).await;
    assert_eq!(
        shape(&read),
        [
            (creek.clone(), place(1, 3)),
            (night.clone(), Value::Null),
            (mbid(24), Value::Null),
            (creek.clone(), Value::Null),
        ]
    );
    assert_eq!(read["entries"][1].get("place"), Some(&Value::Null));
    assert_eq!(
        read["entries"][2].get("release_mbid"),
        Some(&serde_json::Value::Null)
    );
    db.execute("DELETE FROM public.users WHERE id = $1", &[&alice])
        .await
        .unwrap();
}

#[tokio::test]
async fn same_titled_recordings_on_one_release_offer_their_own_disc_and_track() {
    use crate::playlist_import::{choices, on_releases, Match, Names, Row};
    let mut db = connect().await;
    let tx = db.transaction().await.unwrap();
    // Recording IDs sort in reverse disc order. The position must come from the track list.
    let [artist, group, live, second, first] = [41, 42, 43, 44, 45].map(mbid);
    tx.batch_execute(&format!(
        "INSERT INTO mb_artist (mbid, name) VALUES ('{artist}', 'Quartet');
         INSERT INTO mb_release_group (mbid, artist_mbid, name, type) VALUES ('{group}', '{artist}', 'Live', 'Album');
         INSERT INTO mb_release (mbid, title, artist_mbid, release_group_mbid) VALUES ('{live}', 'Live', '{artist}', '{group}');
         INSERT INTO mb_recording (mbid, title, duration_ms) VALUES ('{first}', 'Intro', 60000), ('{second}', 'Intro', 120000);
         INSERT INTO mb_track (release_mbid, recording_mbid, medium_no, track_no) VALUES
           ('{live}', '{first}', 1, 1), ('{live}', '{second}', 2, 1);"
    ))
    .await
    .unwrap();
    let names = Names {
        artist: "Quartet".into(),
        album: "Live".into(),
        title: "Intro".into(),
    };
    let mut found = choices(&tx, &[names]).await.unwrap();
    let row = Row::from(found.pop().unwrap());
    assert_eq!(row.r#match, Match::Uncertain);
    assert_eq!(row.choices.len(), 2);
    for (recording, disc) in [(first, 1), (second, 2)] {
        let choice = row
            .choices
            .iter()
            .find(|c| c.track_mbid == recording)
            .unwrap();
        assert_eq!(choice.disc_count, 2);
        assert_eq!(choice.release_mbid, live);
        assert_eq!(
            choice.place,
            Some(Place {
                medium_no: disc,
                track_no: 1
            })
        );
        assert!(on_releases(&tx, &[(recording, live.clone(), choice.place)])
            .await
            .unwrap());
    }
}

#[tokio::test]
async fn a_song_a_release_lists_twice_is_a_choice_at_each_place() {
    use crate::playlist_import::{choices, on_releases, Match, Names, Row};
    let db = connect().await;
    let ids: Vec<String> = db
        .query(
            "SELECT gen_random_uuid()::text FROM generate_series(1, 6)",
            &[],
        )
        .await
        .unwrap()
        .iter()
        .map(|row| row.get(0))
        .collect();
    let [artist, group, creek, night, reprise, single] = <[String; 6]>::try_from(ids).unwrap();
    let name = format!("Duo {}", &artist[..8]);
    db.batch_execute(&format!(
        "INSERT INTO mb_artist (mbid, name) VALUES ('{artist}', '{name}');
         INSERT INTO mb_release_group (mbid, artist_mbid, name, type) VALUES ('{group}', '{artist}', 'Hours', 'Album');
         INSERT INTO mb_release (mbid, title, artist_mbid, release_group_mbid, year) VALUES
           ('{reprise}', 'Hours (Reprise)', '{artist}', '{group}', 2021), ('{single}', 'Hours (Single)', '{artist}', '{group}', 2021);
         INSERT INTO mb_recording (mbid, title, duration_ms) VALUES ('{creek}', 'Creek', 9000), ('{night}', 'Night', 9000);
         INSERT INTO mb_track (release_mbid, recording_mbid, medium_no, track_no) VALUES
           ('{reprise}', '{creek}', 1, 1), ('{reprise}', '{night}', 1, 2), ('{reprise}', '{creek}', 1, 3),
           ('{single}', '{creek}', 1, 1);"
    ))
    .await
    .unwrap();
    let names = |title: &str, album: &str| Names {
        title: title.into(),
        artist: name.clone(),
        album: album.into(),
    };
    let found = choices(
        &db,
        &[
            names("Creek", "Hours (Reprise)"),
            names("Night", "Hours (Reprise)"),
            names("Creek", "Hours (Single)"),
        ],
    )
    .await;
    let at = |medium_no, track_no| {
        Some(Place {
            medium_no,
            track_no,
        })
    };
    let song = |release: &str, place| (creek.clone(), release.to_owned(), place);
    let mut checked = Vec::new();
    for songs in [
        vec![song(&reprise, at(1, 1)), song(&reprise, at(1, 3))],
        vec![song(&single, None)],
        vec![song(&reprise, None)],
        vec![song(&reprise, at(1, 2))],
        vec![song(&reprise, at(2, 1))],
    ] {
        checked.push(on_releases(&db, &songs).await.unwrap());
    }
    db.batch_execute(&format!(
        "DELETE FROM mb_release WHERE artist_mbid = '{artist}'; DELETE FROM mb_release_group WHERE artist_mbid = '{artist}';
         DELETE FROM mb_artist WHERE mbid = '{artist}'; DELETE FROM mb_recording WHERE mbid IN ('{creek}', '{night}');"
    ))
    .await
    .unwrap();
    let rows: Vec<Row> = found.unwrap().into_iter().map(Row::from).collect();
    let offered = |row: &Row| -> Vec<(String, Option<Place>)> {
        (row.choices.iter())
            .map(|c| (c.release_mbid.clone(), c.place))
            .collect()
    };
    // The file names the edition but not the place, so neither place is picked for the member.
    assert_eq!(rows[0].r#match, Match::Uncertain);
    assert_eq!(
        offered(&rows[0]),
        [(reprise.clone(), at(1, 1)), (reprise.clone(), at(1, 3))]
    );
    assert_eq!(rows[1].r#match, Match::Matched);
    assert_eq!(offered(&rows[1]), [(reprise.clone(), None)]);
    assert_eq!(rows[2].r#match, Match::Matched);
    assert_eq!(offered(&rows[2]), [(single.clone(), None)]);
    // A confirmed row names a place the release lists the song at, or none when it lists it once.
    assert_eq!(checked, [true, true, false, false, false]);
}

#[tokio::test]
async fn an_owner_chooses_the_place_of_a_row_saved_without_one() {
    let mut db = connect().await;
    let id: String = db
        .query_one("SELECT gen_random_uuid()::text", &[])
        .await
        .unwrap()
        .get(0);
    let (alice, bob) = (format!("pl-c-{id}"), format!("pl-d-{id}"));
    seed_owner(&db, &alice).await;
    seed_owner(&db, &bob).await;
    let [creek, night, reprise, single] = [mbid(31), mbid(32), mbid(33), mbid(34)];
    let song = |track: &str| ExportRow::Song {
        track_mbid: track.into(),
        release_mbid: reprise.clone(),
        place: None,
    };
    // Rows as a build without places saved them: the release lists Creek at 1.1 and 1.3, every Creek row names neither.
    let rows = vec![song(&creek), song(&night), song(&creek), song(&creek)];
    let made = done(
        &mut db,
        &alice,
        Command::ImportExport {
            key: "export:prior".into(),
            name: "Prior".into(),
            rows,
        },
    )
    .await;
    let list = made["id"].as_str().unwrap().to_owned();
    let places = |playlist: &Value| -> Vec<Value> {
        (playlist["entries"].as_array().unwrap().iter())
            .map(|e| e["place"].clone())
            .collect()
    };
    let read = done(&mut db, &alice, Command::Read(&list)).await;
    let ids: Vec<String> = (read["entries"].as_array().unwrap().iter())
        .map(|e| e["id"].as_str().unwrap().to_owned())
        .collect();
    let at = |track_no| Place {
        medium_no: 1,
        track_no,
    };
    // `seen` is the place the page showed: the choice is saved only over that one.
    let assign = |entry: &str, release: &str, seen: Option<i16>, track_no| Command::PlaceTrack {
        id: &list,
        entry: entry.into(),
        track_mbid: creek.clone(),
        release_mbid: release.into(),
        seen: seen.map(at),
        place: at(track_no),
    };
    let place = |track_no: i16| json!({"medium_no": 1, "track_no": track_no});

    // Two pages show the same rows with no place. In each table the first page's choice is kept,
    // and the second page, which still shows none, is refused without touching it.
    done(&mut db, &alice, assign(&ids[2], &reprise, None, 3)).await;
    assert!(is(
        run(&mut db, &alice, assign(&ids[2], &reprise, None, 1)).await,
        "conflict"
    ));
    done(&mut db, &alice, assign(&ids[0], &reprise, None, 1)).await;
    assert!(is(
        run(&mut db, &alice, assign(&ids[0], &reprise, None, 3)).await,
        "conflict"
    ));
    let mut want = vec![place(1), Value::Null, place(3), Value::Null];
    assert_eq!(
        places(&done(&mut db, &alice, Command::Read(&list)).await),
        want
    );

    // A change that names the place it replaces goes through; one that names an older place does not.
    done(&mut db, &alice, assign(&ids[2], &reprise, Some(3), 1)).await;
    done(&mut db, &alice, assign(&ids[0], &reprise, Some(1), 3)).await;
    assert!(is(
        run(&mut db, &alice, assign(&ids[2], &reprise, Some(3), 3)).await,
        "conflict"
    ));
    assert!(is(
        run(&mut db, &alice, assign(&ids[0], &reprise, Some(1), 1)).await,
        "conflict"
    ));
    want = vec![place(3), Value::Null, place(1), Value::Null];
    assert_eq!(
        places(&done(&mut db, &alice, Command::Read(&list)).await),
        want
    );

    // Another account cannot choose for it, and a choice made on a stale row changes nothing.
    assert!(is(
        run(&mut db, &bob, assign(&ids[3], &reprise, None, 1)).await,
        "not_found"
    ));
    assert!(is(
        run(&mut db, &alice, assign(&ids[3], &single, None, 1)).await,
        "conflict"
    ));
    assert!(is(
        run(&mut db, &alice, assign(&ids[1], &reprise, None, 1)).await,
        "conflict"
    ));
    assert!(is(
        run(&mut db, &alice, assign(&mbid(39), &reprise, None, 1)).await,
        "conflict"
    ));
    assert_eq!(
        places(&done(&mut db, &alice, Command::Read(&list)).await),
        want
    );

    // The place stays with its row through a reorder.
    done(&mut db, &alice, assign(&ids[3], &reprise, None, 1)).await;
    done(&mut db, &alice, assign(&ids[3], &reprise, Some(1), 3)).await;
    want[3] = place(3);
    let order = vec![
        ids[3].clone(),
        ids[0].clone(),
        ids[1].clone(),
        ids[2].clone(),
    ];
    done(&mut db, &alice, Command::Reorder(&list, order, None)).await;
    want.rotate_right(1);
    assert_eq!(
        places(&done(&mut db, &alice, Command::Read(&list)).await),
        want
    );
    for user in [&alice, &bob] {
        db.execute("DELETE FROM public.users WHERE id = $1", &[user])
            .await
            .unwrap();
    }
}

#[tokio::test]
async fn an_earlier_sign_in_is_found_only_by_the_member_who_had_it() {
    let mut db = connect().await;
    let [alice, bob] = owners(&db, ["pl-e-a", "pl-e-b"]).await;
    let (_, first) = sign_in(&db, &alice, 2_000).await;
    let (_, again) = sign_in(&db, &alice, 3_000).await;
    let (_, other) = sign_in(&db, &bob, 3_000).await;

    // Alice signed in again. The sign-in before still counts as theirs, and it can still send.
    let ask = earlier_sign_in(&mut db, &alice, &first, 1_500, false).await;
    assert_eq!(ask.unwrap(), Some(false));
    // Nobody else had it, and nobody had an unknown one.
    for (user, mark) in [(&bob, &first), (&alice, &other), (&alice, &vec![7; 32])] {
        for end in [false, true] {
            let ask = earlier_sign_in(&mut db, user, mark, 1_500, end).await;
            assert_eq!(ask.unwrap(), None);
        }
    }
    // It ends by its time, for good, and only for Alice.
    let ask = earlier_sign_in(&mut db, &alice, &first, 1_999, false).await;
    assert_eq!(ask.unwrap(), Some(false));
    for now in [2_000, 1_500] {
        let ask = earlier_sign_in(&mut db, &alice, &first, now, false).await;
        assert_eq!(ask.unwrap(), Some(true));
    }
    let ask = earlier_sign_in(&mut db, &alice, &again, 2_000, false).await;
    assert_eq!(ask.unwrap(), Some(false));
    // Or because the member ends it.
    let (_, third) = sign_in(&db, &alice, 3_000).await;
    let ask = earlier_sign_in(&mut db, &alice, &again, 2_000, true).await;
    assert_eq!(ask.unwrap(), Some(true));
    let ask = earlier_sign_in(&mut db, &alice, &third, 2_000, false).await;
    assert_eq!(ask.unwrap(), Some(false));
    let ask = earlier_sign_in(&mut db, &bob, &other, 2_000, false).await;
    assert_eq!(ask.unwrap(), Some(false));
}

#[tokio::test]
async fn a_change_of_who_can_open_a_playlist_does_not_outlive_its_sign_in() {
    let (mut db, mut ending, watch) = (connect().await, connect().await, connect().await);
    let [alice, bob] = owners(&db, ["pl-v-a", "pl-v-b"]).await;
    let made = done(&mut db, &alice, new_playlist("Mine", mbids(1..3))).await;
    let id = made["id"].as_str().unwrap().to_owned();
    let (before, mark) = sign_in(&db, &alice, 2_000).await;
    let (now, _) = sign_in(&db, &alice, 2_000).await;
    let (foreign, _) = sign_in(&db, &bob, 2_000).await;
    let rename = |session_id| Command::Patch {
        id: &id,
        name: Some("Renamed".into()),
        description: None,
        is_public: None,
        folder_id: None,
        session_id,
    };

    done(&mut db, &alice, visibility(&id, true, &before)).await;
    done(&mut db, &alice, visibility(&id, false, &now)).await;

    // The late change waits for the lock that the end of its sign-in holds.
    let pid: i32 = db
        .query_one("SELECT pg_backend_pid()", &[])
        .await
        .unwrap()
        .get(0);
    let tx = ending.transaction().await.unwrap();
    tx.query_one(FENCE, &[&alice]).await.unwrap();
    let late = tokio::spawn({
        let (alice, id, before) = (alice.clone(), id.clone(), before.clone());
        async move {
            let outcome = run(&mut db, &alice, visibility(&id, true, &before)).await;
            (db, outcome)
        }
    });
    loop {
        let waits = "SELECT cardinality(pg_blocking_pids($1)) > 0";
        if watch.query_one(waits, &[&pid]).await.unwrap().get(0) {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    }
    let args: [&(dyn ToSql + Sync); 5] =
        [&alice, &SESSION_BINDING_PREFIX, &mark, &1_000_i64, &true];
    tx.query_one(EARLIER_SIGN_IN, &args).await.unwrap();
    tx.commit().await.unwrap();
    let (mut db, outcome) = late.await.unwrap();
    assert!(is(outcome, "signed_out"));

    for session in [&before, &foreign, &"unknown".to_owned()] {
        let late = run(&mut db, &alice, visibility(&id, true, session)).await;
        assert!(is(late, "signed_out"));
    }
    let read = done(&mut db, &alice, Command::Read(&id)).await;
    assert_eq!(read["is_public"], false);
    // A change of something else is not held back, and the sign-in of now still can.
    done(&mut db, &alice, rename(&before)).await;
    let read = done(&mut db, &alice, visibility(&id, true, &now)).await;
    assert_eq!(
        (&read["is_public"], &read["name"]),
        (&true.into(), &"Renamed".into())
    );
}

#[tokio::test]
async fn a_new_order_replaces_only_the_order_it_was_made_from() {
    let mut db = connect().await;
    let id: String = db
        .query_one("SELECT gen_random_uuid()::text", &[])
        .await
        .unwrap()
        .get(0);
    let owner = format!("pl-order-{id}");
    seed_owner(&db, &owner).await;
    let songs = mbids(1..5);
    let made = done(&mut db, &owner, new_playlist("Mix", songs.clone())).await;
    let id = made["id"].as_str().unwrap().to_owned();
    let hash = |order: &[String]| -> String {
        use sha2::Digest;
        let sum = sha2::Sha256::digest(order.join(","));
        sum.iter().map(|byte| format!("{byte:02x}")).collect()
    };
    let moved = |from: usize, to: usize| {
        let mut order = songs.clone();
        let song = order.remove(from);
        order.insert(to, song);
        order
    };
    // The phone and the laptop both read `songs`. The phone saves its order first.
    let (phone, laptop) = (moved(3, 0), moved(0, 1));
    let seen = Some(hash(&songs));
    done(
        &mut db,
        &owner,
        Command::Reorder(&id, phone.clone(), seen.clone()),
    )
    .await;
    assert!(is(
        run(&mut db, &owner, Command::Reorder(&id, laptop.clone(), seen)).await,
        "conflict"
    ));
    let read = done(&mut db, &owner, Command::Read(&id)).await;
    assert_eq!(tracks(&read), phone);
    // From the order that is there, the same move is saved.
    let command = Command::Reorder(&id, laptop.clone(), Some(hash(&phone)));
    done(&mut db, &owner, command).await;
    let read = done(&mut db, &owner, Command::Read(&id)).await;
    assert_eq!(tracks(&read), laptop);
}

#[tokio::test]
async fn enhance_retries_and_undo_only_affect_the_batch_insertions() {
    let mut db = connect().await;
    let suffix: String = db
        .query_one("SELECT gen_random_uuid()::text", &[])
        .await
        .unwrap()
        .get(0);
    let user = format!("enhance-{suffix}");
    seed_owner(&db, &user).await;
    let playlist = done(&mut db, &user, new_playlist("Mix", mbids(0..12))).await;
    let id = playlist["id"].as_str().unwrap();
    let key = "00000000-0000-4000-8000-000000000001";

    // Another device adds one suggestion while Enhance is held.
    done(
        &mut db,
        &user,
        Command::AddTracks(id, vec![mbid(12).into()]),
    )
    .await;
    let mut batch = songs(mbids(12..22));
    batch[1].release_mbid = Some(mbid(100));
    let first = done(&mut db, &user, Command::Enhance(id, key.into(), batch)).await;
    assert_eq!(tracks(&first).len(), 22);
    assert_eq!(first["entries"][13]["release_mbid"], mbid(100));
    let inserted: Vec<String> = serde_json::from_value(first["added_mbids"].clone()).unwrap();
    assert_eq!(inserted.len(), 9);
    assert!(!inserted.contains(&mbid(12)));

    // A retry with different suggestions still consumes only the original batch.
    let retry = done(
        &mut db,
        &user,
        Command::Enhance(id, key.into(), songs(mbids(22..32))),
    )
    .await;
    assert_eq!(tracks(&retry), tracks(&first));
    assert_eq!(retry["added_mbids"], first["added_mbids"]);

    // Removing and manually re-adding a batch song creates a new insertion.
    done(&mut db, &user, Command::RemoveTrack(id, mbid(13))).await;
    done(
        &mut db,
        &user,
        Command::AddTracks(id, vec![mbid(13).into()]),
    )
    .await;
    let undone = done(&mut db, &user, Command::UndoEnhance(id, key.into())).await;
    let after = done(&mut db, &user, Command::Read(id)).await;
    assert_eq!(undone, after);
    assert_eq!(tracks(&undone), mbids(0..14));
    done(&mut db, &user, Command::UndoEnhance(id, key.into())).await;
    let late = done(
        &mut db,
        &user,
        Command::Enhance(id, key.into(), songs(mbids(12..22))),
    )
    .await;
    assert_eq!(tracks(&late), tracks(&after));
    assert_eq!(late["added_mbids"], serde_json::json!([]));

    // Receipts are scoped to a playlist and its owner.
    let other_user = format!("enhance-other-{suffix}");
    seed_owner(&db, &other_user).await;
    assert!(is(
        run(&mut db, &other_user, Command::UndoEnhance(id, key.into())).await,
        "not_found"
    ));
    assert!(is(
        run(
            &mut db,
            &other_user,
            Command::Enhance(id, key.into(), songs(mbids(22..32)))
        )
        .await,
        "not_found"
    ));
    let other = done(&mut db, &user, new_playlist("Other", vec![])).await;
    let other_id = other["id"].as_str().unwrap();
    let new = done(
        &mut db,
        &user,
        Command::Enhance(other_id, key.into(), songs(mbids(22..32))),
    )
    .await;
    assert_eq!(tracks(&new).len(), 10);

    db.execute(
        "DELETE FROM public.users WHERE id = ANY($1)",
        &[&vec![user, other_user]],
    )
    .await
    .unwrap();
}
