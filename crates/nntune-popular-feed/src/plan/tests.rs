use super::*;
use std::cell::RefCell;
use Source::*;

const MBID: &str = "8538e728-ca0b-4321-b7e5-cff6565dd4c0";
const OTHER: &str = "c4a72fcd-e291-43c8-a546-9ce1764ff31b";

fn block_on<F: std::future::Future>(f: F) -> F::Output {
    let mut cx = std::task::Context::from_waker(std::task::Waker::noop());
    let std::task::Poll::Ready(v) = std::future::Future::poll(std::pin::pin!(f), &mut cx) else {
        panic!("fakes never pend")
    };
    v
}

/// `(source, country, position, artist, title, isrc)`; `""` is none.
type Row<'a> = (Source, &'a str, u32, &'a str, &'a str, &'a str);

fn some(s: &str) -> Option<String> {
    (!s.is_empty()).then(|| s.to_string())
}

fn entry(position: u32, artist: &str, title: &str, isrc: &str) -> Entry {
    let mut e = Entry::default();
    (e.position, e.artist, e.title) = (position, artist.into(), title.into());
    e.isrc = some(isrc);
    e
}

/// Consecutive rows with the same source and country form one chart.
fn charts(rows: &[Row]) -> Vec<Chart> {
    let mut out: Vec<Chart> = Vec::new();
    for &(source, country, pos, artist, title, isrc) in rows {
        let (country, e) = (some(country), entry(pos, artist, title, isrc));
        match out.last_mut() {
            Some(c) if (c.source, &c.country) == (source, &country) => c.entries.push(e),
            _ => out.push(Chart {
                source,
                country,
                entries: vec![e],
            }),
        }
    }
    out
}

fn ranked(rows: &[Row]) -> Vec<String> {
    let row = |c: &Candidate| format!("{} {}x{}", c.entry.title, c.charts, c.entry.position);
    rank(charts(rows), &Settings::default())
        .iter()
        .map(row)
        .collect()
}

#[test]
fn tracks_on_more_charts_rank_first_then_best_position() {
    let got = ranked(&[
        (ChartApi, "", 1, "Solo", "Top", "GBAAA0000001"),
        (ChartApi, "", 2, "Duo & G", "Hit", "GBAAA0000002"),
        (ChartApi, "", 3, "Solo", "Top", "GBAAA0000001"),
        (ChartApi, "", 4, " ", "", ""),
        (RssChart, "us", 9, "duo feat. X", "HIT!", ""),
        (RssChart, "us", 5, "Late", "Low", ""),
        (HtmlChart, "global", 7, "Late", "Low (feat. Y)", ""),
        (RssChart, "gb", 1, "Off", "Country", ""),
        (ScrobbleChart, "", 1, "Off", "Source", ""),
    ]);
    assert_eq!(got, ["Hit 2x2", "Low 2x5", "Top 1x1"]);
}

#[test]
fn merging_respects_exact_ids_and_chart_identity() {
    let got = ranked(&[
        // Conflicting ISRCs and bracketed versions stay apart.
        (ChartApi, "", 1, "A", "Song", "GBAAA0000001"),
        (ChartApi, "", 2, "A", "Song", "GBAAA0000002"),
        (ChartApi, "", 3, "A", "Song (Live)", ""),
        // A later row joins two partial matches into one candidate.
        (RssChart, "us", 4, "B", "Color", ""),
        (ChartApi, "", 5, "B", "Colour", "USAAA0000001"),
        (ChartApi, "", 6, "B", "Color", "USAAA0000001"),
        // The same chart supplied twice counts once.
        (HtmlChart, "us", 7, "C", "Twice", ""),
        (RssChart, "us", 8, "D", "Other", ""),
        (HtmlChart, "us", 9, "C", "Twice", ""),
    ]);
    let want = [
        "Color 2x4",
        "Song 1x1",
        "Song 1x2",
        "Song (Live) 1x3",
        "Twice 1x7",
        "Other 1x8",
    ];
    assert_eq!(got, want);
}

#[test]
fn merged_candidates_keep_every_id_and_artist_credit() {
    let mut charts = charts(&[
        (RssChart, "us", 1, "Band", "Song", ""),
        (ArtistTop, "", 3, "Band", "Song", ""),
        (ArtistTop, "", 4, "Band", "Song", ""),
        (ChartApi, "", 2, "BAND", "song", "USAAA0000001"),
    ]);
    let lb = &mut charts[1].entries;
    (lb[0].recording_mbid, lb[0].artist_mbids) = (Some(MBID.into()), vec![MBID.into()]);
    (lb[1].recording_mbid, lb[1].artist_mbids) = (Some(MBID.into()), vec![OTHER.into()]);
    let ranked = rank(charts, &Settings::default());
    assert_eq!(
        (ranked.len(), ranked[0].charts, ranked[0].entry.position),
        (1, 3, 1)
    );
    let e = &ranked[0].entry;
    assert_eq!(e.isrc.as_deref(), Some("USAAA0000001"));
    assert_eq!(e.recording_mbid.as_deref(), Some(MBID));
    assert_eq!(e.artist_mbids, [MBID, OTHER]);
}

/// Answers by title and records every check.
struct Seen(Vec<(&'static str, Option<Skip>)>, RefCell<Vec<String>>);

impl History for Seen {
    async fn check(&self, c: &Candidate) -> Result<Option<Skip>, FeedError> {
        self.1.borrow_mut().push(c.entry.title.clone());
        let hit = self.0.iter().find(|(t, _)| *t == c.entry.title);
        hit.map_or(Err(FeedError::Store), |(_, s)| Ok(*s))
    }
}

fn candidates(titles: &[&str]) -> Vec<Candidate> {
    let one = |(i, title)| Candidate {
        entry: entry(i, "Keep", title, ""),
        charts: 1,
    };
    (1..).zip(titles.iter().copied()).map(one).collect()
}

fn titles(plan: &Plan) -> String {
    let picked = plan.picked.iter().map(|c| c.entry.title.clone());
    let skip = |(c, s): &(Candidate, Skip)| format!("{}:{s:?}", c.entry.title);
    let all: Vec<_> = picked.chain(plan.skipped.iter().map(skip)).collect();
    all.join(" ")
}

#[test]
fn plan_skips_blocked_and_known_tracks_within_the_budget() {
    use Skip::*;
    let mut rows = candidates(&["A", "B", "C", "D", "E", "F", "G", "H", "I"]);
    rows[1].entry.artist_mbids = vec![OTHER.into(), MBID.into()];
    let mut settings = Settings::default();
    (settings.blocked_artists, settings.tracks_per_run) = (vec![MBID.into()], 3);
    let known = [
        ("C", Some(Catalogued)),
        ("D", Some(Queued)),
        ("E", Some(Rejected)),
    ];
    let fresh = [("A", None), ("F", None), ("G", None), ("H", None)];
    let seen = Seen([&known[..], &fresh[..]].concat(), RefCell::default());
    let got = block_on(plan(rows.clone(), &settings, 0, &seen)).unwrap();
    let want = "A F G B:BlockedArtist C:Catalogued D:Queued E:Rejected";
    assert_eq!((got.budget, titles(&got).as_str()), (3, want));
    assert_eq!(*seen.1.borrow(), ["A", "C", "D", "E", "F", "G"]);

    // The cap leaves 2 after 23 today, and none (and no checks) after 25.
    let capped = block_on(plan(rows.clone(), &settings, 23, &seen)).unwrap();
    assert_eq!((capped.budget, &titles(&capped)[..4]), (2, "A F "));
    let none = Seen(Vec::new(), RefCell::default());
    let full = block_on(plan(rows, &settings, 30, &none)).unwrap();
    assert_eq!((full.budget, titles(&full).as_str()), (0, ""));
    assert!(none.1.borrow().is_empty());
    // Known tracks can't make the run look up more than the cap.
    let known = block_on(plan(candidates(&["C"; 150]), &settings, 0, &seen)).unwrap();
    assert_eq!((known.skipped.len(), seen.1.borrow().len()), (100, 111));
    settings.tracks_per_run = 101;
    let invalid = block_on(plan(candidates(&["A"]), &settings, 0, &none));
    assert_eq!(invalid, Err(FeedError::Malformed));
    settings.tracks_per_run = 3;
    let broken = block_on(plan(candidates(&["X"]), &settings, 0, &none));
    assert_eq!(broken, Err(FeedError::Store));
}
