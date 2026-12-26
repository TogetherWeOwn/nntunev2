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
    )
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
        tracks,
    }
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
        tracks: vec![a.clone(), b.clone(), c.clone(), a.clone()],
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
    };
    assert!(is(run(&mut db, &bob, create).await, "invalid"));

    let patch = Command::Patch {
        id: &id,
        name: Some("Mix 2".into()),
        description: None,
        is_public: Some(true),
        folder_id: Some(None),
    };
    let patched = done(&mut db, &alice, patch).await;
    assert_eq!(
        (patched["name"].clone(), patched["folder_id"].clone()),
        ("Mix 2".into(), Value::Null)
    );
    done(
        &mut db,
        &alice,
        Command::AddTracks(&id, vec![c.clone(), d.clone()]),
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
            run(&mut db, &alice, Command::Reorder(&id, wrong)).await,
            "conflict"
        ));
    }
    done(
        &mut db,
        &alice,
        Command::Reorder(&id, vec![d.clone(), a.clone(), c.clone()]),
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
        },
        Command::Delete(&id),
        Command::Duplicate(&id),
        Command::AddTracks(&id, vec![a.clone()]),
        Command::RemoveTrack(&id, a.clone()),
        Command::Reorder(&id, vec![d.clone(), a.clone(), c.clone()]),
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
    assert!(public.get("folder_id").is_none() && public.get("user_id").is_none());
    assert!(is(
        run(&mut db, &bob, Command::ReadPublic(&copy_id)).await,
        "not_found"
    ));

    let import = || {
        Command::Import(vec![ImportRow {
            local_id: "local-1".into(),
            name: "Old".into(),
            tracks: vec![a.clone(), b.clone()],
        }])
    };
    let first = done(&mut db, &alice, import()).await;
    let again = done(&mut db, &alice, import()).await;
    assert_eq!(first, again);
    let imported = first["playlists"][0]["id"].as_str().unwrap().to_owned();
    assert_eq!(
        tracks(&done(&mut db, &alice, Command::Read(&imported)).await),
        [a.clone(), b.clone()]
    );

    let full = new_playlist("Full", mbids(10..10 + MAX_TRACKS));
    let full = done(&mut db, &alice, full).await;
    let full_id = full["id"].as_str().unwrap().to_owned();
    assert!(is(
        run(&mut db, &alice, Command::AddTracks(&full_id, vec![mbid(1)])).await,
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
    let mut ids = Vec::new();
    for (name, public) in [
        (format!("Late {token} drive"), true),
        (format!("{token} night"), true),
        (format!("Hidden {token}"), false),
    ] {
        let made = done(&mut db, &alice, new_playlist(&name, mbids(1..3))).await;
        let id = made["id"].as_str().unwrap().to_owned();
        let patch = Command::Patch {
            id: &id,
            name: None,
            description: None,
            is_public: Some(public),
            folder_id: None,
        };
        done(&mut db, &alice, patch).await;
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
    done(&mut db, &user, Command::AddTracks(id, vec![mbid(12)])).await;
    let first = done(
        &mut db,
        &user,
        Command::Enhance(id, key.into(), mbids(12..22)),
    )
    .await;
    assert_eq!(tracks(&first).len(), 22);
    let inserted: Vec<String> = serde_json::from_value(first["added_mbids"].clone()).unwrap();
    assert_eq!(inserted.len(), 9);
    assert!(!inserted.contains(&mbid(12)));

    // A retry with different suggestions still consumes only the original batch.
    let retry = done(
        &mut db,
        &user,
        Command::Enhance(id, key.into(), mbids(22..32)),
    )
    .await;
    assert_eq!(tracks(&retry), tracks(&first));
    assert_eq!(retry["added_mbids"], first["added_mbids"]);

    // Removing and manually re-adding a batch song creates a new insertion.
    done(&mut db, &user, Command::RemoveTrack(id, mbid(13))).await;
    done(&mut db, &user, Command::AddTracks(id, vec![mbid(13)])).await;
    done(&mut db, &user, Command::UndoEnhance(id, key.into())).await;
    let after = done(&mut db, &user, Command::Read(id)).await;
    assert_eq!(tracks(&after), mbids(0..14));
    done(&mut db, &user, Command::UndoEnhance(id, key.into())).await;
    let late = done(
        &mut db,
        &user,
        Command::Enhance(id, key.into(), mbids(12..22)),
    )
    .await;
    assert_eq!(tracks(&late), tracks(&after));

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
            Command::Enhance(id, key.into(), mbids(22..32))
        )
        .await,
        "not_found"
    ));
    let other = done(&mut db, &user, new_playlist("Other", vec![])).await;
    let other_id = other["id"].as_str().unwrap();
    let new = done(
        &mut db,
        &user,
        Command::Enhance(other_id, key.into(), mbids(22..32)),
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
