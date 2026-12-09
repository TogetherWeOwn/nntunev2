use super::*;
use std::time::Duration;
use tokio_postgres::{config::Host, Client, Config, NoTls};

pub(crate) async fn connect() -> Client {
    let config: Config = std::env::var("NNTUNE_TEST_DATABASE_URL")
        .expect("requires the disposable Actions database")
        .parse()
        .unwrap();
    assert_eq!(config.get_dbname(), Some("nntune_ci"));
    assert!(config.get_hostaddrs().is_empty());
    assert!(matches!(config.get_hosts(), [Host::Tcp(host)]
        if matches!(host.as_str(), "localhost" | "127.0.0.1" | "::1")));
    let (client, connection) = config.connect(NoTls).await.unwrap();
    tokio::spawn(async move { connection.await.unwrap() });
    client
        .batch_execute("SET statement_timeout = '10s'")
        .await
        .unwrap();
    client
}

fn event(playback_number: u8, event: ListenEvent) -> ListenEventBody {
    ListenEventBody {
        playback_id: format!("40c325c0-2cee-489d-a8b6-fbe9371556{playback_number:02x}"),
        track_id: "catalogue-42".into(),
        event,
    }
}

fn grant_play_id(number: u8) -> String {
    crate::b64::encode(&[
        0x40, 0xc3, 0x25, 0xc0, 0x2c, 0xee, 0x48, 0x9d, 0xa8, 0xb6, 0xfb, 0xe9, 0x37, 0x15, 0x56,
        number,
    ])
}

pub(crate) async fn seed_owner(client: &Client, owner: &str) {
    client
        .execute(
            "INSERT INTO public.users (id,email,created_at) VALUES ($1,$2,1000)",
            &[&owner, &format!("{owner}@example.test")],
        )
        .await
        .unwrap();
}

pub(crate) async fn seed_lease(client: &Client, owner: &str, number: u8) {
    client
        .execute(
            "INSERT INTO public.playback_leases (user_id,session_id,track_id,play_id,epoch,expires_at,updated_at)
             VALUES ($1,'tab','catalogue-42',$2,1,1045,1000)
             ON CONFLICT (user_id) DO UPDATE SET play_id = EXCLUDED.play_id",
            &[&owner, &grant_play_id(number)],
        )
        .await
        .unwrap();
}

#[tokio::test]
async fn history_uses_the_grant_privacy_decision() {
    use crate::playback::LeaseAcquire;
    use crate::worker_entry::private_aware_lease_for_postgres_test;
    use ListenEvent::{Complete, Skip, Start};
    use WriteOutcome::{Conflict, Written};

    let mut client = connect().await;
    let owner = format!("listen-privacy-{:x}", rand::random::<u64>());
    seed_owner(&client, &owner).await;
    let owner = owner.as_str();
    let connection = &client;
    let set_private = |on| async move {
        if on {
            connection
                .execute(
                    "INSERT INTO public.private_sessions (user_id,session_id,expires_at)
                 VALUES ($1,'tab',EXTRACT(EPOCH FROM now())::bigint + 300)",
                    &[&owner],
                )
                .await
                .unwrap();
        } else {
            connection
                .execute(
                    "DELETE FROM public.private_sessions WHERE user_id = $1",
                    &[&owner],
                )
                .await
                .unwrap();
        }
    };
    let acquire = |number| async move {
        let result = private_aware_lease_for_postgres_test(
            connect().await,
            owner,
            "tab",
            "catalogue-42",
            &grant_play_id(number),
            1000,
            1045,
            false,
        )
        .await
        .unwrap();
        assert_eq!(
            result,
            LeaseAcquire::Acquired {
                epoch: u64::from(number)
            }
        );
    };
    let mut writer = connect().await;
    assert_eq!(write(&mut writer, owner, event(1, Start)).await, Conflict);
    set_private(true).await;
    acquire(1).await;
    assert_eq!(write(&mut writer, owner, event(1, Start)).await, Conflict);
    set_private(false).await;
    for phase in [Start, Skip, Complete] {
        assert_eq!(write(&mut writer, owner, event(1, phase)).await, Conflict);
    }
    assert!(export(&client, owner, None).await.unwrap().is_empty());

    acquire(2).await;
    assert_eq!(write(&mut writer, owner, event(2, Start)).await, Written);
    set_private(true).await;
    acquire(3).await;
    assert_eq!(write(&mut writer, owner, event(2, Start)).await, Written);
    assert_eq!(write(&mut writer, owner, event(2, Complete)).await, Written);
    assert_eq!(write(&mut writer, owner, event(3, Start)).await, Conflict);
    let rows = export(&client, owner, None).await.unwrap();
    assert_eq!(
        rows.iter().map(|row| row.event).collect::<Vec<_>>(),
        [Complete, Start]
    );
    assert!(rows
        .iter()
        .all(|row| row.playback_id == event(2, Start).playback_id));
    let lease = client
        .query_one(
            "SELECT play_id, epoch, expires_at FROM public.playback_leases WHERE user_id = $1",
            &[&owner],
        )
        .await
        .unwrap();
    assert_eq!(lease.get::<_, &str>(0), grant_play_id(3));
    assert_eq!(lease.get::<_, i64>(1), 3);
    assert_eq!(lease.get::<_, i64>(2), 1045);
    client
        .execute("DELETE FROM public.users WHERE id = $1", &[&owner])
        .await
        .unwrap();
    first_admission_requires_each_lease_predicate().await;
    extra_slot_lease_admits_only_its_own_live_play().await;
}

async fn pid(client: &Client) -> i32 {
    let row = client
        .query_one("SELECT pg_backend_pid()", &[])
        .await
        .unwrap();
    row.get(0)
}

async fn write(client: &mut Client, owner: &str, body: ListenEventBody) -> WriteOutcome {
    record(client, owner, &body, 1000).await.unwrap()
}

#[tokio::test]
async fn clear_and_terminal_write_share_owner_fence() {
    use ListenEvent::{Complete, Start};
    use WriteOutcome::{AccountDeleting, Conflict, Written};
    let mut clearer = connect().await;
    let mut writer = connect().await;
    let (writer_pid, clearer_pid) = (pid(&writer).await, pid(&clearer).await);
    let suffix = rand::random::<u64>();
    let owner = format!("listen-{suffix:x}-owner");
    let other = format!("listen-{suffix:x}-other");
    seed_owner(&clearer, &owner).await;
    seed_owner(&clearer, &other).await;
    seed_lease(&clearer, &owner, 1).await;
    seed_lease(&clearer, &other, 2).await;
    assert_eq!(write(&mut writer, &owner, event(1, Start)).await, Written);
    let before = export(&clearer, &owner, None).await.unwrap();
    assert_eq!(write(&mut writer, &other, event(2, Start)).await, Written);
    assert_eq!(export(&clearer, &owner, None).await.unwrap(), before);
    let other_rows = export(&clearer, &other, None).await.unwrap();
    let other_cursor = other_rows[0].cursor();
    let cursor = ExportCursor::parse(Some(&other_cursor)).unwrap();
    let foreign_page = export(&clearer, &owner, cursor.as_ref()).await.unwrap();
    assert!(foreign_page.is_empty());

    let tx = begin_write(&mut clearer).await.unwrap();
    clear_in_transaction(&tx, &owner).await.unwrap();
    let write_owner = owner.clone();
    let terminal = tokio::spawn(async move {
        let result = write(&mut writer, &write_owner, event(1, Complete)).await;
        (writer, result)
    });
    tokio::time::timeout(Duration::from_secs(3), async {
        loop {
            let blockers: Vec<i32> = tx
                .query_typed_one("SELECT pg_blocking_pids($1)", &[(&writer_pid, Type::INT4)])
                .await
                .unwrap()
                .get(0);
            if blockers.contains(&clearer_pid) {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("terminal must wait on the clearing transaction");
    tx.commit().await.unwrap();
    let (mut writer, result) = terminal.await.unwrap();
    assert_eq!(result, Conflict);
    assert!(export(&clearer, &owner, None).await.unwrap().is_empty());
    assert_eq!(export(&clearer, &other, None).await.unwrap(), other_rows);
    seed_lease(&clearer, &owner, 3).await;
    for phase in [Start, Complete] {
        let body = event(3, phase);
        assert_eq!(write(&mut writer, &owner, body.clone()).await, Written);
        assert_eq!(
            record(&mut writer, &owner, &body, 2000).await.unwrap(),
            Written
        );
    }
    let result = write(&mut writer, &owner, event(3, ListenEvent::Skip)).await;
    assert_eq!(result, Conflict);
    let rows = export(&clearer, &owner, None).await.unwrap();
    assert_eq!(
        rows.iter()
            .map(|row| (row.event, row.recorded_at))
            .collect::<Vec<_>>(),
        [(Complete, 1000), (Start, 1000)]
    );
    let cursor = ExportCursor::parse(Some(&rows[0].cursor())).unwrap();
    let after_completion = export(&clearer, &owner, cursor.as_ref()).await.unwrap();
    assert_eq!(after_completion, rows[1..]);

    for number in 4..=104 {
        seed_lease(&clearer, &owner, number).await;
        assert_eq!(
            write(&mut writer, &owner, event(number, Start)).await,
            Written
        );
    }
    let rows = export(&clearer, &owner, None).await.unwrap();
    assert_eq!(rows.len(), EXPORT_PAGE_SIZE + 1);
    let cursor = ExportCursor::parse(Some(&rows[EXPORT_PAGE_SIZE - 1].cursor())).unwrap();
    let rest = export(&clearer, &owner, cursor.as_ref()).await.unwrap();
    assert_eq!(rest.len(), 3);
    assert_eq!(rest[0], rows[EXPORT_PAGE_SIZE]);

    clearer
        .execute(
            "UPDATE public.users SET deleting_at = now() WHERE id = $1",
            &[&owner],
        )
        .await
        .unwrap();
    let result = write(&mut writer, &owner, event(4, Start)).await;
    assert_eq!(result, AccountDeleting);
    let cleanup = "DELETE FROM public.users WHERE id IN ($1, $2)";
    clearer.execute(cleanup, &[&owner, &other]).await.unwrap();
    public_clear_commits_for_other_connections_and_keeps_other_owner().await;
}

async fn public_clear_commits_for_other_connections_and_keeps_other_owner() {
    use ListenEvent::Start;
    use WriteOutcome::Written;
    let (mut clearer, mut writer, reader) = (connect().await, connect().await, connect().await);
    let suffix = rand::random::<u64>();
    let owner = format!("listen-{suffix:x}-clear");
    let other = format!("listen-{suffix:x}-keep");
    for (number, id) in [(1, &owner), (2, &other)] {
        seed_owner(&clearer, id).await;
        seed_lease(&clearer, id, number).await;
        assert_eq!(write(&mut writer, id, event(number, Start)).await, Written);
    }
    assert_eq!(export(&reader, &owner, None).await.unwrap().len(), 1);
    let kept = export(&reader, &other, None).await.unwrap();
    assert_eq!(kept.len(), 1);

    clear(&mut clearer, &owner).await.unwrap();
    // A separate connection can only see the delete if clear committed it.
    assert!(export(&reader, &owner, None).await.unwrap().is_empty());
    assert_eq!(export(&reader, &other, None).await.unwrap(), kept);
    let cleanup = "DELETE FROM public.users WHERE id IN ($1, $2)";
    clearer.execute(cleanup, &[&owner, &other]).await.unwrap();
}

async fn first_admission_requires_each_lease_predicate() {
    use ListenEvent::Start;
    use WriteOutcome::{Conflict, Written};
    let mut client = connect().await;
    let suffix = rand::random::<u64>();
    let owner = format!("listen-{suffix:x}-nolease");
    let other = format!("listen-{suffix:x}-lease");
    seed_owner(&client, &owner).await;
    seed_owner(&client, &other).await;
    let other = other.as_str();

    // Owner: only another account holds the lease.
    seed_lease(&client, other, 1).await;
    assert_eq!(write(&mut client, &owner, event(1, Start)).await, Conflict);
    assert_eq!(write(&mut client, other, event(1, Start)).await, Written);
    // Track: same lease and play id, different catalogue track.
    seed_lease(&client, other, 2).await;
    let mut wrong_track = event(2, Start);
    wrong_track.track_id = "catalogue-43".into();
    assert_eq!(write(&mut client, other, wrong_track).await, Conflict);
    assert_eq!(write(&mut client, other, event(2, Start)).await, Written);
    // Play id: lease still names playback 2.
    assert_eq!(write(&mut client, other, event(3, Start)).await, Conflict);
    seed_lease(&client, other, 3).await;
    assert_eq!(write(&mut client, other, event(3, Start)).await, Written);
    // Expiry: the lease expires at 1045 and must be strictly in the future.
    seed_lease(&client, other, 4).await;
    let expired = record(&mut client, other, &event(4, Start), 1045).await;
    assert_eq!(expired.unwrap(), Conflict);
    let live = record(&mut client, other, &event(4, Start), 1044).await;
    assert_eq!(live.unwrap(), Written);

    assert!(export(&client, &owner, None).await.unwrap().is_empty());
    assert_eq!(export(&client, other, None).await.unwrap().len(), 4);
    let cleanup = "DELETE FROM public.users WHERE id IN ($1, $2)";
    client.execute(cleanup, &[&owner, &other]).await.unwrap();
}

/// A play held only in an extra lease slot (`playback_lease_slots`) admits
/// its first event while live, and nothing once that slot was released.
async fn extra_slot_lease_admits_only_its_own_live_play() {
    use ListenEvent::Start;
    use WriteOutcome::{Conflict, Written};
    let mut client = connect().await;
    let owner = format!("listen-{:x}-slot", rand::random::<u64>());
    seed_owner(&client, &owner).await;
    let slot = |number: u8, expires_at: i64| {
        (
            "INSERT INTO public.playback_lease_slots (user_id,slot,session_id,track_id,play_id,epoch,expires_at,updated_at,continuation_deadline)
             VALUES ($1,1,'channel-2','catalogue-42',$2,1,$3,1000,1900)
             ON CONFLICT (user_id, slot) DO UPDATE SET play_id = EXCLUDED.play_id, expires_at = EXCLUDED.expires_at",
            grant_play_id(number),
            expires_at,
        )
    };
    // Slot 0 holds a different play; only slot 1 names playback 7.
    seed_lease(&client, &owner, 6).await;
    let (sql, play, expires) = slot(7, 1045);
    client
        .execute(sql, &[&owner, &play, &expires])
        .await
        .unwrap();
    assert_eq!(write(&mut client, &owner, event(7, Start)).await, Written);
    // Another account's live extra-slot play is never admitted for it.
    let stranger = format!("{owner}-other");
    seed_owner(&client, &stranger).await;
    let (sql, play, expires) = slot(9, 1045);
    client
        .execute(sql, &[&stranger, &play, &expires])
        .await
        .unwrap();
    assert_eq!(write(&mut client, &owner, event(9, Start)).await, Conflict);
    assert_eq!(
        write(&mut client, &stranger, event(9, Start)).await,
        Written
    );
    client
        .execute("DELETE FROM public.users WHERE id = $1", &[&stranger])
        .await
        .unwrap();
    // Released (expiry 0): no first event is admitted for playback 8.
    let (sql, play, expires) = slot(8, 0);
    client
        .execute(sql, &[&owner, &play, &expires])
        .await
        .unwrap();
    assert_eq!(write(&mut client, &owner, event(8, Start)).await, Conflict);
    client
        .execute("DELETE FROM public.users WHERE id = $1", &[&owner])
        .await
        .unwrap();
}

#[tokio::test]
async fn play_counts_are_read_only_from_three_distinct_members() {
    let client = connect().await;
    let suffix = rand::random::<u64>();
    let members: Vec<String> = (0..4).map(|n| format!("counts-{suffix:x}-{n}")).collect();
    for member in &members {
        seed_owner(&client, member).await;
    }
    let (a, b) = (
        format!("counts-{suffix:x}-a"),
        format!("counts-{suffix:x}-b"),
    );
    // One ledger row is one play: `seconds` of audio served, at `at`. Returns its key.
    let play = |member: usize, track: &str, seconds: i32, at: i64| {
        let (user, track) = (members[member].clone(), track.to_owned());
        let client = &client;
        async move {
            let key = format!("play:{user}:{track}:{:x}", rand::random::<u64>());
            let bytes = i64::from(seconds) * 48_000;
            client
                .execute(
                    "INSERT INTO public.stream_play_ledger \
                     (idempotency_key, user_id, track_id, period_month, stream_seconds, bytes_served, recorded_at) \
                     VALUES ($1, $2, $3, '2026-12', $4, $5, $6)",
                    &[&key, &user, &track, &seconds, &bytes, &at],
                )
                .await
                .unwrap();
            key
        }
    };
    // `a`: three members, one of them twice in a day. `b`: two members play it and a third stops after 10 seconds.
    for (member, at) in [(0, 1000), (0, 1000), (1, 1000), (2, 100)] {
        play(member, &a, 60, at).await;
    }
    for member in 0..2 {
        play(member, &b, 60, 1000).await;
    }
    play(2, &b, 10, 1000).await;
    let ids = [a.clone(), b.clone()];
    let read = |since: i64| crate::play_counts::read(&client, &ids, &ids, since);

    let counts = read(50).await.unwrap();
    // Three member-days (a member's repeats in one day count once), shown to the nearest 5.
    assert_eq!(counts.tracks.get(&a), Some(&5));
    assert_eq!(counts.tracks.get(&b), None);
    assert_eq!(counts.monthly_listeners, Some(5));
    // Only plays since the cutoff make monthly listeners; two members are below the floor.
    assert_eq!(read(500).await.unwrap().monthly_listeners, None);
    // Today is left out, so a play that just landed cannot be told apart from the count before it.
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs() as i64;
    play(3, &b, 60, now).await;
    assert_eq!(read(500).await.unwrap().tracks.get(&b), None);
    // A third member playing `b` on an earlier day lifts it over the floor; a private-session play never counts.
    let key = play(3, &b, 60, 1000).await;
    assert_eq!(read(500).await.unwrap().tracks.get(&b), Some(&5));
    client
        .execute(
            "INSERT INTO public.private_plays (user_id, play_key, marked_at) VALUES ($1, $2, 1000)",
            &[&members[3], &key],
        )
        .await
        .unwrap();
    assert_eq!(read(500).await.unwrap().tracks.get(&b), None);

    // The Daylist history: only UUID-shaped ids that join a track, inside [from, until),
    // of 30 seconds or more and outside private sessions.
    let row = client
        .query_one(
            "INSERT INTO public.tracks (mbid, release_id, title, medium_no, track_no) \
             VALUES (gen_random_uuid(), gen_random_uuid(), 'T', 1, 1) RETURNING id::text, mbid::text",
            &[],
        )
        .await
        .unwrap();
    let (track, recording): (String, String) = (row.get(0), row.get(1));
    play(0, &track, 60, 1500).await;
    play(0, &track, 60, 2000).await;
    play(0, &track, 20, 1600).await;
    let private = play(0, &track, 60, 1700).await;
    client
        .execute(
            "INSERT INTO public.private_plays (user_id, play_key, marked_at) VALUES ($1, $2, 1700)",
            &[&members[0], &private],
        )
        .await
        .unwrap();
    let found = crate::play_counts::history(&client, &members[0], 0, 2000)
        .await
        .unwrap();
    assert_eq!(found.len(), 1);
    assert_eq!(
        (found[0].track_id.as_str(), found[0].mbid.as_str()),
        (track.as_str(), recording.as_str())
    );
    // Taste exclusions: a listed track, and a track held by an excluded playlist of the member's.
    let held = client
        .query_one(
            "INSERT INTO public.tracks (mbid, release_id, title, medium_no, track_no) \
             VALUES (gen_random_uuid(), gen_random_uuid(), 'H', 1, 1) RETURNING id::text",
            &[],
        )
        .await
        .unwrap()
        .get::<_, String>(0);
    play(0, &held, 60, 1800).await;
    assert_eq!(
        crate::play_counts::history(&client, &members[0], 0, 2000)
            .await
            .unwrap()
            .len(),
        2
    );
    let public_id = format!("excl-playlist-{suffix:x}");
    client
        .execute(
            "INSERT INTO public.member_playlists (id, user_id, name, created_at, updated_at) \
             VALUES ($1, $2, 'P', 0, 0)",
            &[&public_id, &members[0]],
        )
        .await
        .unwrap();
    client
        .execute(
            "INSERT INTO public.member_playlist_tracks (playlist_id, track_mbid, position, added_at) \
             SELECT $1, mbid::text, 0, 0 FROM public.tracks WHERE id = $2::text::uuid",
            &[&public_id, &held],
        )
        .await
        .unwrap();
    for (kind, target) in [("track", &track), ("playlist", &public_id)] {
        client
            .execute(
                "INSERT INTO public.taste_exclusions (user_id, kind, target_id, created_at) \
                 VALUES ($1, $2, $3, 0)",
                &[&members[0], &kind, target],
            )
            .await
            .unwrap();
        let left = crate::play_counts::history(&client, &members[0], 0, 2000)
            .await
            .unwrap();
        assert_eq!(left.len(), if kind == "track" { 1 } else { 0 });
    }
    // The account export lists the member's own playlists with the saved items.
    let saved = client
        .query(
            crate::preference_rows::export_saved_statement(),
            &[&members[0]],
        )
        .await
        .unwrap();
    assert_eq!(saved.len(), 1);
    assert_eq!(saved[0].get::<_, String>("item_id"), public_id);
    assert_eq!(
        saved[0]
            .get::<_, String>("track_ids")
            .split('\u{1f}')
            .count(),
        1
    );
    for member in &members {
        client
            .execute("DELETE FROM public.users WHERE id = $1", &[member])
            .await
            .unwrap();
    }
}
