use super::*;
use crate::listen_history::postgres_tests::connect;

#[tokio::test]
async fn tag_new_finds_only_releases_of_this_calendar_year() {
    let mut client = connect().await;
    let tx = client.transaction().await.unwrap();
    // One album each for last year, this year and next, with enough releases to be searchable.
    tx.batch_execute(
        "CREATE TEMP TABLE album ON COMMIT DROP AS
           SELECT gen_random_uuid() AS mbid, gen_random_uuid() AS recording, title,
                  extract(year FROM now() AT TIME ZONE 'UTC')::int + offs AS year
           FROM (VALUES ('Zzqx Last', -1), ('Zzqx This', 0), ('Zzqx Next', 1)) v (title, offs);
         CREATE TEMP TABLE edition ON COMMIT DROP AS
           SELECT gen_random_uuid() AS mbid, album.mbid AS album, album.title, album.year, n
           FROM album, generate_series(1, 5) n;
         INSERT INTO public.mb_release_group (mbid, name) SELECT mbid, title FROM album;
         INSERT INTO public.mb_release (mbid, title, year, release_group_mbid)
           SELECT mbid, title, year, album FROM edition;
         INSERT INTO public.mb_recording (mbid, release_mbid, title)
           SELECT a.recording, e.mbid, a.title || ' Song'
           FROM album a JOIN edition e ON e.album = a.mbid AND e.n = 1;
         INSERT INTO public.mb_track (release_mbid, recording_mbid, medium_no, track_no)
           SELECT e.mbid, a.recording, 1, 1 FROM album a JOIN edition e ON e.album = a.mbid;
         SELECT public.mb_refresh_search();",
    )
    .await
    .unwrap();

    let query = parse_search_query("q=zzqx+tag%3Anew").unwrap();
    let found = search_mirror(&tx, &query, None).await.unwrap();

    let albums: Vec<_> = found.albums.iter().map(|a| a.title.as_str()).collect();
    let tracks: Vec<_> = found.tracks.iter().map(|t| t.title.as_str()).collect();
    assert_eq!(albums, ["Zzqx This"]);
    assert_eq!(tracks, ["Zzqx This Song"]);
}
