//! Every credited artist of a recording, from the mirror's
//! `mb_recording_credit` table (migration 0086). Only the recordings in
//! `mb_search_track` have rows, so a hit without any keeps its release artist.

use std::collections::HashMap;

use serde::{Deserialize, Serialize};
use tokio_postgres::types::Type;

use crate::{handlers::StoreError, postgres::PgQuery};

const CREDITS_SQL: &str = "SELECT recording_mbid::text AS recording, artist_mbid::text AS mbid, \
     credited_name AS name, join_phrase \
     FROM public.mb_recording_credit \
     WHERE recording_mbid = ANY($1::text[]::uuid[]) ORDER BY recording_mbid, position";

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CreditedArtist {
    pub mbid: String,
    pub name: String,
    /// What MusicBrainz puts after the name, spaces included: " feat. ", " & ", ", ".
    pub join_phrase: String,
}

/// What a track shows for its artists: the list and the string to display.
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

    /// The release artist alone, for a recording with no credit rows.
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
}

/// A response row that shows a recording's artists.
pub trait Credited {
    /// The recording to look up; `None` for a row that is not a track.
    fn recording(&self) -> Option<&str>;
    fn set_credit(&mut self, credit: Credit);
}

/// The credits of some recordings, by lowercase recording MBID.
#[derive(Debug, Default)]
pub struct Credits(HashMap<String, Credit>);

impl FromIterator<(String, CreditedArtist)> for Credits {
    /// Rows must arrive in position order within each recording.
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
    /// One batched primary-key read for all of `recordings`.
    pub async fn read(db: &impl PgQuery, recordings: &[&str]) -> Result<Self, StoreError> {
        if recordings.is_empty() {
            return Ok(Self::default());
        }
        let rows = db
            .query_typed(CREDITS_SQL, &[(&recordings, Type::TEXT_ARRAY)])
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

    /// Replace the credit of each hit that has one.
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
        // A name with no id still displays, but is not a linkable artist.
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

    /// Against migration 0086's table, on rows rolled back at the end. Positions are
    /// inserted out of order: `position` decides the order.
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
}
