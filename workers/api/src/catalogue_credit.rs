use std::collections::HashMap;

use serde::{Deserialize, Serialize};
use tokio_postgres::types::Type;

use crate::{
    handlers::StoreError,
    postgres::{MirrorQuery, PgQuery},
};

const CREDITS_SQL: &str = "SELECT recording_mbid::text AS recording, artist_mbid::text AS mbid, \
     credited_name AS name, join_phrase \
     FROM public.mb_recording_credit \
     WHERE recording_mbid = ANY($1::text[]::uuid[]) ORDER BY recording_mbid, position";

const PACKED_CREDITS_SQL: &str = include_str!("compact_credits.sql");
/// The one artist whose releases list a recording. Releases by Various Artists do not count.
/// 387 is Compilation, Soundtrack, DJ-mix and Mixtape in `secondary_types` (0087). Those often
/// hold other artists' songs, so on their own they name nobody.
const ONLY_ARTIST_SQL: &str = "SELECT a.mbid::text AS mbid, a.name FROM public.mb_artist a \
     WHERE a.mbid = (SELECT min(r.artist_mbid::text)::uuid FROM public.mb_track t \
       JOIN public.mb_release r ON r.mbid = t.release_mbid \
       LEFT JOIN public.mb_release_group_info g ON g.release_group_mbid = r.release_group_mbid \
       WHERE t.recording_mbid = $1::text::uuid AND r.artist_mbid <> ALL($2::text[]::uuid[]) \
       HAVING count(DISTINCT r.artist_mbid) = 1 \
         AND bool_or(coalesce(g.secondary_types, 0) & 387 = 0))";

const PACKED_ONLY_ARTIST_SQL: &str = "
    SELECT a.mbid::text AS mbid, a.name
    FROM mb_pruned.mb_artist_lookup(ARRAY(
        SELECT min(c.artist_mbid::text)::uuid
        FROM mb_pruned.mb_credits_for_recording($1::text::uuid) c
        LEFT JOIN public.mb_release_group_info g ON g.release_group_mbid = c.release_group_mbid
        WHERE c.artist_mbid <> ALL($2::text[]::uuid[])
        HAVING count(DISTINCT c.artist_mbid) = 1
           AND bool_or(coalesce(g.secondary_types, 0) & 387 = 0)
    )) a";

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CreditedArtist {
    pub mbid: String,
    pub name: String,
    pub join_phrase: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Credit {
    pub artists: Vec<CreditedArtist>,
    pub artist_credit: Option<String>,
}

impl Credit {
    fn new(artists: Vec<CreditedArtist>) -> Self {
        let display = artists
            .iter()
            .fold(String::new(), |shown, a| shown + &a.name + &a.join_phrase);
        Self {
            artist_credit: Some(display),
            artists,
        }
    }

    pub fn single(artist_mbid: Option<&str>, artist: Option<&str>) -> Self {
        let artist = artist.filter(|name| !name.is_empty());
        Self {
            artists: artist_mbid
                .zip(artist)
                .map(|(mbid, name)| CreditedArtist {
                    mbid: mbid.into(),
                    name: name.into(),
                    join_phrase: String::new(),
                })
                .into_iter()
                .collect(),
            artist_credit: artist.map(Into::into),
        }
    }

    /// For a recording with no stored credit: its artist where the catalogue has only one answer.
    pub(crate) async fn only_artist(
        db: &impl PgQuery,
        recording: &str,
    ) -> Result<Option<Self>, tokio_postgres::Error> {
        let placeholders = &crate::mixes::PLACEHOLDER_ARTISTS[..];
        db.query_mirror_opt(
            ONLY_ARTIST_SQL,
            PACKED_ONLY_ARTIST_SQL,
            &[(&recording, Type::TEXT), (&placeholders, Type::TEXT_ARRAY)],
        )
        .await?
        .map(|row| {
            let (mbid, name): (String, String) = (row.try_get("mbid")?, row.try_get("name")?);
            Ok(Self::single(Some(&mbid), Some(&name)))
        })
        .transpose()
    }
}

pub trait Credited {
    fn recording(&self) -> Option<&str>;
    fn set_credit(&mut self, credit: Credit);
}

#[derive(Debug, Default)]
pub struct Credits(HashMap<String, Credit>);

impl FromIterator<(String, CreditedArtist)> for Credits {
    fn from_iter<I: IntoIterator<Item = (String, CreditedArtist)>>(rows: I) -> Self {
        let mut grouped: HashMap<String, Vec<CreditedArtist>> = HashMap::new();
        for (recording, artist) in rows {
            grouped.entry(recording).or_default().push(artist);
        }
        Self(
            grouped
                .into_iter()
                .map(|(recording, artists)| (recording, Credit::new(artists)))
                .collect(),
        )
    }
}

impl Credits {
    /// The credits the mirror holds for `recordings`. While it has withdrawn its fill (a packet
    /// waits for the fill's reconcile, or a rolled-back replay stopped keeping it) they may be
    /// stale, so none are read.
    pub async fn read(db: &impl PgQuery, recordings: &[&str]) -> Result<Self, StoreError> {
        if recordings.is_empty()
            || crate::catalogue::filled(db).await == crate::catalogue::Filled::Withdrawn
        {
            return Ok(Self::default());
        }
        let rows = db
            .query_mirror(
                CREDITS_SQL,
                PACKED_CREDITS_SQL,
                &[(&recordings, Type::TEXT_ARRAY)],
            )
            .await
            .map_err(|_| StoreError)?;
        rows.iter()
            .map(|row| {
                Ok((
                    row.try_get("recording")?,
                    CreditedArtist {
                        mbid: row.try_get("mbid")?,
                        name: row.try_get("name")?,
                        join_phrase: row.try_get("join_phrase")?,
                    },
                ))
            })
            .collect::<Result<_, tokio_postgres::Error>>()
            .map_err(|_| StoreError)
    }

    pub fn get(&self, recording: &str) -> Option<&Credit> {
        self.0.get(recording)
    }

    pub fn apply<T: Credited>(&self, hits: &mut [T]) {
        for hit in hits {
            if let Some(credit) = hit.recording().and_then(|r| self.0.get(r)) {
                hit.set_credit(credit.clone());
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn artist(name: &str, join_phrase: &str) -> (String, CreditedArtist) {
        let mbid = format!("00000000-0000-4000-8000-{:012}", name.len());
        let artist = CreditedArtist {
            mbid,
            name: name.into(),
            join_phrase: join_phrase.into(),
        };
        ("rec".into(), artist)
    }

    fn display(rows: &[(&str, &str)]) -> Option<String> {
        let credits: Credits = rows.iter().map(|(n, j)| artist(n, j)).collect();
        credits.get("rec").and_then(|c| c.artist_credit.clone())
    }

    #[test]
    fn credit_joins_names_with_their_own_join_phrases() {
        assert_eq!(
            display(&[("The Weeknd", " feat. "), ("Daft Punk", "")]).as_deref(),
            Some("The Weeknd feat. Daft Punk")
        );
        assert_eq!(
            display(&[("Queen", " & "), ("David Bowie", "")]).as_deref(),
            Some("Queen & David Bowie")
        );
        assert_eq!(
            display(&[("A", ", "), ("B", " & "), ("C", "")]).as_deref(),
            Some("A, B & C")
        );
        assert_eq!(display(&[("Solo", "")]).as_deref(), Some("Solo"));
    }

    #[test]
    fn credits_keep_row_order_and_each_artist() {
        let credits: Credits = [("A", ", "), ("B", "")]
            .iter()
            .map(|(n, j)| artist(n, j))
            .collect();
        let credit = credits.get("rec").unwrap();
        let names: Vec<_> = credit.artists.iter().map(|a| a.name.as_str()).collect();
        assert_eq!(names, ["A", "B"]);
        assert_eq!(credit.artists[0].join_phrase, ", ");
    }

    #[test]
    fn a_recording_without_rows_falls_back_to_its_release_artist() {
        let mbid = "11111111-1111-4111-8111-111111111111";
        let one = Credit::single(Some(mbid), Some("Release Artist"));
        assert_eq!(one.artist_credit.as_deref(), Some("Release Artist"));
        assert_eq!(
            one.artists,
            [CreditedArtist {
                mbid: mbid.into(),
                name: "Release Artist".into(),
                join_phrase: String::new(),
            }]
        );
        assert_eq!(Credit::single(None, None), Credit::default());
        assert_eq!(Credit::single(Some(mbid), Some("")), Credit::default());
        let named = Credit::single(None, Some("Nameless"));
        assert_eq!(named.artist_credit.as_deref(), Some("Nameless"));
        assert!(named.artists.is_empty());
    }

    #[test]
    fn apply_replaces_only_the_hits_that_have_credits() {
        struct Hit(&'static str, Credit);
        impl Credited for Hit {
            fn recording(&self) -> Option<&str> {
                Some(self.0)
            }
            fn set_credit(&mut self, credit: Credit) {
                self.1 = credit;
            }
        }
        let credits: Credits = [artist("A", " & "), artist("B", "")].into_iter().collect();
        let mut hits = [
            Hit("rec", Credit::default()),
            Hit("other", Credit::default()),
        ];
        credits.apply(&mut hits);
        assert_eq!(hits[0].1.artist_credit.as_deref(), Some("A & B"));
        assert_eq!(hits[1].1, Credit::default());
    }
}

#[cfg(all(test, feature = "postgres-tests"))]
mod postgres_tests {
    use super::*;

    const FEAT: &str = "c0c0c0c0-0000-4000-8000-000000000001";
    const AMP: &str = "c0c0c0c0-0000-4000-8000-000000000002";
    const THREE: &str = "c0c0c0c0-0000-4000-8000-000000000003";
    const UNLOADED: &str = "c0c0c0c0-0000-4000-8000-000000000004";

    #[tokio::test]
    async fn reads_every_position_in_order_and_skips_unloaded_recordings() {
        let mut client = crate::listen_history::postgres_tests::connect().await;
        let tx = client.transaction().await.unwrap();
        let artist = |n: u8| format!("a0a0a0a0-0000-4000-8000-{n:012}");
        tx.batch_execute(&format!(
            "INSERT INTO mb_recording (mbid, title) VALUES \
               ('{FEAT}', 'Feat'), ('{AMP}', 'Amp'), ('{THREE}', 'Three'), ('{UNLOADED}', 'Unloaded');
             INSERT INTO mb_recording_credit (recording_mbid, position, artist_mbid, credited_name, join_phrase) VALUES \
               ('{FEAT}', 1, '{b}', 'Daft Punk', ''), ('{FEAT}', 0, '{a}', 'The Weeknd', ' feat. '),
               ('{AMP}', 0, '{a}', 'Queen', ' & '), ('{AMP}', 1, '{b}', 'David Bowie', ''),
               ('{THREE}', 2, '{c}', 'C', ''), ('{THREE}', 0, '{a}', 'A', ', '), ('{THREE}', 1, '{b}', 'B', ' & ');",
            a = artist(1),
            b = artist(2),
            c = artist(3),
        ))
        .await
        .unwrap();
        let credits = Credits::read(&tx, &[FEAT, AMP, THREE, UNLOADED])
            .await
            .unwrap();
        let shown = |mbid| credits.get(mbid).and_then(|c| c.artist_credit.as_deref());
        assert_eq!(shown(FEAT), Some("The Weeknd feat. Daft Punk"));
        assert_eq!(shown(AMP), Some("Queen & David Bowie"));
        assert_eq!(shown(THREE), Some("A, B & C"));
        assert_eq!(shown(UNLOADED), None);
        let mbids: Vec<_> = credits
            .get(THREE)
            .unwrap()
            .artists
            .iter()
            .map(|a| a.mbid.clone())
            .collect();
        assert_eq!(mbids, [artist(1), artist(2), artist(3)]);
        assert!(Credits::read(&tx, &[]).await.unwrap().get(FEAT).is_none());
    }

    /// Two performers one release apart, so leaving out any credit can name the wrong one.
    #[tokio::test]
    async fn a_compilation_performer_counts_every_credit_in_any_row_order() {
        const COMPILATION: &str = "c0c0c0c0-0000-4000-8000-000000000005";
        let mut client = crate::listen_history::postgres_tests::connect().await;
        let tx = client.transaction().await.unwrap();
        tx.batch_execute(&format!(
            "INSERT INTO mb_artist (mbid, name) VALUES ('{FEAT}', 'Fewer'), ('{AMP}', 'More'), \
               ('{various}', 'Various Artists') ON CONFLICT (mbid) DO NOTHING;
             INSERT INTO mb_release (mbid, title, artist_mbid) \
               VALUES ('{COMPILATION}', 'Compilation', '{various}');",
            various = crate::catalogue::VARIOUS_ARTISTS_MBID,
        ))
        .await
        .unwrap();
        let mut expected = Vec::new();
        for credits in [199, 200, 201, 1000] {
            for order in ["n", "-n", "md5(n::text)"] {
                let track = expected.len();
                let title = format!("{credits} by {order}");
                // 'Fewer' has the earlier releases, so it also wins a tie.
                tx.batch_execute(&format!(
                    "INSERT INTO mb_recording (mbid, title) VALUES (md5('{title}')::uuid, '{title}');
                     INSERT INTO mb_release (mbid, title, artist_mbid, year) \
                       SELECT md5('{title}' || n)::uuid, 'Release', \
                              CASE WHEN n < {credits} / 2.0 THEN '{FEAT}' ELSE '{AMP}' END::uuid, 1000 + n \
                       FROM generate_series(1, {credits}) n ORDER BY {order};
                     INSERT INTO mb_track (release_mbid, recording_mbid, medium_no, track_no) \
                       SELECT md5('{title}' || n)::uuid, md5('{title}')::uuid, 1, 1 \
                       FROM generate_series(1, {credits}) n ORDER BY {order};
                     INSERT INTO mb_track (release_mbid, recording_mbid, medium_no, track_no) \
                       VALUES ('{COMPILATION}', md5('{title}')::uuid, 1, {track});"
                ))
                .await
                .unwrap();
                expected.push((title, "More".to_owned()));
            }
        }
        let shown = || async {
            let rows = tx
                .query(
                    crate::catalogue::release_tracks_statement(
                        crate::catalogue::TrackTitles::Printed,
                    ),
                    &[&COMPILATION, &100_i64],
                )
                .await
                .unwrap();
            rows.iter()
                .map(|row| (row.get("title"), row.get("artist_name")))
                .collect::<Vec<(String, String)>>()
        };
        assert_eq!(shown().await, expected);

        tx.batch_execute(&format!(
            "SAVEPOINT credited;
             UPDATE mb_release SET artist_mbid = '{FEAT}' WHERE mbid IN \
               (SELECT md5(title || split_part(title, ' ', 1))::uuid FROM mb_recording WHERE title LIKE '% by %')"
        ))
        .await
        .unwrap();
        let updated: Vec<_> = expected
            .iter()
            .map(|(title, _)| (title.clone(), "Fewer".to_owned()))
            .collect();
        assert_eq!(shown().await, updated);
        tx.batch_execute("ROLLBACK TO credited").await.unwrap();
        assert_eq!(shown().await, expected);
    }
}
