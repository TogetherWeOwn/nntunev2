use super::*;
use crate::listen_history::postgres_tests::connect;
use tokio_postgres::Transaction;

const NOW: u64 = 4_000_000_000;
const DAY: i64 = 86_400;

fn id(kind: u8, n: u8) -> String {
    format!("cc{kind:02x}0000-0000-4000-8000-0000000000{n:02x}")
}

fn track(n: u8) -> String {
    id(1, n)
}
fn recording(n: u8) -> String {
    id(2, n)
}
fn release(n: u8) -> String {
    id(3, n)
}

async fn seed_track(
    tx: &Transaction<'_>,
    n: u8,
    release_n: u8,
    published: bool,
    added_days_ago: Option<i64>,
) {
    tx.execute(
        "INSERT INTO public.tracks (id, mbid, release_id, title, medium_no, track_no)
         VALUES ($1::text::uuid, $2::text::uuid, $3::text::uuid, $4, 1, $5)",
        &[
            &track(n),
            &recording(n),
            &release(release_n),
            &format!("Track {n}"),
            &i32::from(n),
        ],
    )
    .await
    .unwrap();
    tx.execute(
        "INSERT INTO public.mb_recording (mbid, release_mbid, title, duration_ms)
         VALUES ($1::text::uuid, $2::text::uuid, $3, 1000)",
        &[&recording(n), &release(release_n), &format!("Track {n}")],
    )
    .await
    .unwrap();
    if !published {
        return;
    }
    let at = NOW as i64 - added_days_ago.unwrap_or(30) * DAY;
    let seq: i64 = tx
        .query_one(
            "INSERT INTO public.ingest_jobs (id, user_id, idempotency_key, accepted_at, status)
             VALUES ($1, 'chart-u1', $1, $2, 'done') RETURNING accepted_seq",
            &[&format!("chart-job-{n}"), &at],
        )
        .await
        .unwrap()
        .get(0);
    tx.execute(
        "INSERT INTO public.catalogue_s3_sources (track_id, accepted_seq) VALUES ($1::text::uuid, $2)",
        &[&track(n), &seq],
    )
    .await
    .unwrap();
}

async fn play(
    tx: &Transaction<'_>,
    user: u8,
    track_n: u8,
    seconds: i32,
    days_ago: i64,
    private: bool,
) {
    let user = format!("chart-u{user}");
    let key = format!(
        "play:{user}:{}:p{track_n}d{days_ago}s{seconds}{private}",
        track(track_n)
    );
    tx.execute(
        "INSERT INTO public.stream_play_ledger
             (idempotency_key, user_id, track_id, period_month, stream_seconds, bytes_served, recorded_at)
         VALUES ($1, $2, $3, '2096-01', $4, 1000000, $5)",
        &[&key, &user, &track(track_n), &seconds, &(NOW as i64 - days_ago * DAY - 60)],
    )
    .await
    .unwrap();
    if private {
        tx.execute(
            "INSERT INTO public.private_plays (user_id, play_key, marked_at) VALUES ($1, $2, 1)",
            &[&user, &key],
        )
        .await
        .unwrap();
    }
}

fn shown<T>(found: &Candidates<T>, title: impl Fn(&T) -> &str) -> Vec<(String, u64)> {
    found
        .entries
        .iter()
        .map(|e| (title(&e.hit).to_owned(), e.plays))
        .collect()
}

#[tokio::test]
async fn charts_count_public_plays_of_enough_members_and_nothing_else() {
    let mut client = connect().await;
    let tx = client.transaction().await.unwrap();
    for n in 1..=6 {
        tx.execute(
            "INSERT INTO public.users (id, email, created_at) VALUES ($1, $2, 1000)",
            &[&format!("chart-u{n}"), &format!("chart-u{n}@example.test")],
        )
        .await
        .unwrap();
    }
    tx.execute(
        "INSERT INTO public.service_accounts (user_id, created_at) VALUES ('chart-u6', 1)",
        &[],
    )
    .await
    .unwrap();
    tx.batch_execute("CREATE TABLE public.catalogue_s3_sources (track_id uuid PRIMARY KEY, accepted_seq bigint NOT NULL)")
        .await
        .unwrap();
    tx.execute(
        "INSERT INTO public.mb_artist (mbid, name) VALUES ($1::text::uuid, 'Artist')",
        &[&id(4, 1)],
    )
    .await
    .unwrap();
    tx.execute(
        "INSERT INTO public.mb_release_group (mbid, name, artist_mbid) VALUES ($1::text::uuid, 'Group', $2::text::uuid)",
        &[&id(5, 1), &id(4, 1)],
    )
    .await
    .unwrap();
    for (n, group) in [
        (1u8, Some(1u8)),
        (6, Some(1)),
        (2, None),
        (3, None),
        (4, None),
        (5, None),
    ] {
        tx.execute(
            "INSERT INTO public.mb_release (mbid, artist_mbid, title, year, release_group_mbid)
             VALUES ($1::text::uuid, $2::text::uuid, $3, 1973, $4::text::uuid)",
            &[
                &release(n),
                &id(4, 1),
                &format!("Release {n}"),
                &group.map(|g| id(5, g)),
            ],
        )
        .await
        .unwrap();
        if group.is_none() {
            tx.execute(
                "INSERT INTO public.mb_release_group (mbid, name) VALUES ($1::text::uuid, $2)",
                &[&id(5, 10 + n), &format!("Group {n}")],
            )
            .await
            .unwrap();
            tx.execute(
                "UPDATE public.mb_release SET release_group_mbid = $2::text::uuid WHERE mbid = $1::text::uuid",
                &[&release(n), &id(5, 10 + n)],
            )
            .await
            .unwrap();
        }
    }
    seed_track(&tx, 1, 1, true, Some(1)).await;
    seed_track(&tx, 2, 1, true, Some(20)).await;
    seed_track(&tx, 3, 2, true, Some(5)).await;
    seed_track(&tx, 4, 3, true, Some(2)).await;
    seed_track(&tx, 5, 4, true, Some(3)).await;
    seed_track(&tx, 6, 5, false, None).await;
    seed_track(&tx, 7, 6, true, Some(30)).await;
    for user in [1, 2, 3] {
        play(&tx, user, 1, 200, 0, false).await;
        play(&tx, user, 6, 200, 0, false).await;
        play(&tx, user, 7, 200, 0, false).await;
    }
    play(&tx, 1, 1, 200, 1, false).await;
    play(&tx, 4, 1, 200, 2, false).await;
    play(&tx, 5, 1, 5, 0, false).await;
    for user in [1, 4] {
        play(&tx, user, 2, 200, 0, false).await;
    }
    for user in [1, 2] {
        play(&tx, user, 3, 200, 0, false).await;
    }
    for user in [1, 2] {
        play(&tx, user, 4, 200, 0, false).await;
    }
    play(&tx, 3, 4, 200, 0, true).await;
    play(&tx, 6, 4, 200, 0, false).await;

    let tracks_day = read_tracks(&tx, &tx, Chart::TracksDay, NOW).await.unwrap();
    assert_eq!(
        shown(&tracks_day, |hit| &hit.title),
        [("Track 1".into(), 3), ("Track 7".into(), 3)]
    );
    assert_eq!(tracks_day.generated_at, NOW);
    let tracks_week = read_tracks(&tx, &tx, Chart::TracksWeek, NOW).await.unwrap();
    assert_eq!(
        shown(&tracks_week, |hit| &hit.title),
        [("Track 1".into(), 5), ("Track 7".into(), 3)]
    );

    let albums = read_albums(&tx, &tx, Chart::AlbumsDay, NOW).await.unwrap();
    assert_eq!(shown(&albums, |hit| &hit.title), [("Group".into(), 5 + 3)]);
    assert_eq!(
        albums.entries[0].recordings,
        [recording(1), recording(2), recording(7)]
    );

    let trending = read_tracks(&tx, &tx, Chart::Trending, NOW).await.unwrap();
    assert_eq!(
        shown(&trending, |hit| &hit.title),
        [
            ("Track 1".into(), 5),
            ("Track 4".into(), 0),
            ("Track 5".into(), 0),
            ("Track 3".into(), 0)
        ]
    );

    // The song chart carries the stored explicit mark of the songs it lists, and nothing for an unknown one.
    tx.execute(
        "INSERT INTO public.recording_explicit (recording_mbid, explicit, checked_at) VALUES ($1::text::uuid, TRUE, 1)",
        &[&recording(1)],
    )
    .await
    .unwrap();
    let listed: Vec<String> = tracks_week
        .recordings()
        .into_iter()
        .map(str::to_owned)
        .collect();
    let asked: Vec<&str> = listed.iter().map(String::as_str).collect();
    let flags = crate::explicit_flag::read(&tx, &asked, NOW as i64)
        .await
        .unwrap();
    let playable: Playable = listed.iter().map(|m| (m.clone(), None::<String>)).collect();
    let body = tracks_response(Chart::TracksWeek, tracks_week, &playable, &flags);
    let marks: Vec<_> = body["items"]
        .as_array()
        .unwrap()
        .iter()
        .map(|i| {
            (
                i["track"]["title"].as_str().unwrap().to_owned(),
                i["track"]["explicit"].as_bool(),
            )
        })
        .collect();
    assert_eq!(
        marks,
        [
            ("Track 1".to_owned(), Some(true)),
            ("Track 7".to_owned(), None)
        ]
    );
}
