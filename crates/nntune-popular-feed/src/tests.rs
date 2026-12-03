//! Fixtures are source responses recorded on 2026-12-03, trimmed to the
//! fields the parsers read (tags dropped; the HTML page reduced to the
//! position and artist-and-title cells of its chart rows).

use super::*;

const LB_ARTIST: &str = include_str!("../tests/fixtures/artist_top_recordings.json");
const API_CHART: &str = include_str!("../tests/fixtures/chart_api_tracks.json");
const API_TRACK: &str = include_str!("../tests/fixtures/chart_api_track.json");
const RSS: &str = include_str!("../tests/fixtures/rss_chart_songs.json");
const HTML: &str = include_str!("../tests/fixtures/html_chart_daily.html");
const DM: &str = "8538e728-ca0b-4321-b7e5-cff6565dd4c0";
const SILENCE: &str = "8caee4aa-bc6e-454d-b8ab-16695a398c75";
const VIOLATOR: &str = "f534d67f-8da8-485f-9758-f92edab6d4ee";
// Invented IDs: no real recording-to-genre association is committed.
const GENRE: &str = "00000000-0000-4000-8000-00000000000a";
const TAGGED: &str = "00000000-0000-4000-8000-00000000000b";
const UNTAGGED: &str = "00000000-0000-4000-8000-00000000000c";

fn names(entries: &[Entry]) -> Vec<(u32, &str, &str)> {
    entries
        .iter()
        .map(|e| (e.position, e.artist.as_str(), e.title.as_str()))
        .collect()
}

#[test]
fn listenbrainz_keeps_exact_ids_and_skips_rows_without_a_recording_mbid() {
    let all = listenbrainz::parse_artist_top(LB_ARTIST.as_bytes(), &[]).unwrap();
    assert_eq!(all.len(), 8);
    assert_eq!(names(&all)[0], (1, "Depeche Mode", "Enjoy the Silence"));
    assert_eq!(all[0].recording_mbid.as_deref(), Some(SILENCE));
    assert_eq!(all[0].release_mbid.as_deref(), Some(VIOLATOR));
    assert_eq!(all[0].artist_mbids, [DM]);
    let rows = format!(
        r#"[{{"recording_mbid":null}},{{"recording_mbid":"../{UNTAGGED}"}},
            {{"recording_mbid":"{}","release_mbid":"x","artist_mbids":["{DM}","x"]}}]"#,
        UNTAGGED.to_uppercase()
    );
    let one = listenbrainz::parse_artist_top(rows.as_bytes(), &[]).unwrap();
    assert_eq!(
        (one.len(), one[0].position),
        (1, 3),
        "ranks survive skipped rows"
    );
    assert_eq!(one[0].recording_mbid.as_deref(), Some(UNTAGGED));
    assert_eq!(
        (one[0].release_mbid.as_deref(), &one[0].artist_mbids[..]),
        (None, &[DM.to_owned()][..])
    );
    let many = format!(
        "[{}]",
        vec![format!(r#"{{"recording_mbid":"{UNTAGGED}"}}"#); 30].join(",")
    );
    let capped = listenbrainz::parse_artist_top(many.as_bytes(), &[]).unwrap();
    assert_eq!(capped.len(), listenbrainz::PER_ARTIST);
    assert_eq!(
        listenbrainz::parse_artist_top(b"{}", &[]),
        Err(FeedError::Malformed)
    );
}

#[test]
fn listenbrainz_genre_blocklist_applies_while_parsing_and_no_tag_is_kept() {
    let tagged = format!(
        r#"[{{"recording_mbid":"{TAGGED}","tags":[{{"tag":"t","genre_mbid":"{GENRE}"}}]}},
            {{"recording_mbid":"{UNTAGGED}","tags":[{{"tag":"t"}}]}}]"#
    );
    for blocked in [GENRE.to_owned(), GENRE.to_uppercase()] {
        let kept = listenbrainz::parse_artist_top(tagged.as_bytes(), &[blocked]).unwrap();
        assert_eq!(names(&kept), [(2, "", "")]);
        assert_eq!(kept[0].recording_mbid.as_deref(), Some(UNTAGGED));
        assert!(!serde_json::to_string(&kept).unwrap().contains("genre"));
    }
}

#[test]
fn chart_api_lists_tracks_and_reads_the_isrc() {
    let entries = chart_api::parse_chart(API_CHART.as_bytes()).unwrap();
    assert_eq!(entries.len(), 10);
    assert_eq!(names(&entries)[0], (1, "Shakira", "Dai Dai"));
    assert_eq!(entries[0].track_ref.as_deref(), Some("4015341011"));
    let isrc = chart_api::parse_track_isrc(API_TRACK.as_bytes()).unwrap();
    assert_eq!(isrc.as_deref(), Some("USQX92602558"));
    assert_eq!(
        chart_api::parse_track_isrc(br#"{"isrc":"usqx9260255"}"#),
        Ok(None)
    );
    assert_eq!(
        chart_api::parse_track_isrc(br#"{"isrc":" usqx92602558 "}"#),
        Ok(isrc)
    );
}

#[test]
fn chart_api_errors_inside_a_200_are_typed() {
    let quota = br#"{"error":{"type":"Exception","message":"Quota limit exceeded","code":4}}"#;
    assert_eq!(chart_api::parse_chart(quota), Err(FeedError::RateLimited));
    assert_eq!(
        chart_api::parse_track_isrc(quota),
        Err(FeedError::RateLimited)
    );
    let none = br#"{"error":{"type":"DataException","message":"no data","code":800}}"#;
    assert_eq!(
        (
            chart_api::parse_chart(none),
            chart_api::parse_track_isrc(none)
        ),
        (Ok(vec![]), Ok(None))
    );
    let other = br#"{"error":{"code":300}}"#;
    assert_eq!(chart_api::parse_chart(other), Err(FeedError::Upstream(200)));
    assert_eq!(chart_api::parse_chart(b"{}"), Err(FeedError::Malformed));
    let masked = br#"{"error":{"code":4},"error":null,"data":[]}"#;
    assert_eq!(chart_api::parse_chart(masked), Err(FeedError::Malformed));
    for positional in [&b"[null, []]"[..], b"[null, null, 1]"] {
        assert_eq!(
            chart_api::parse_chart(positional),
            Err(FeedError::Malformed)
        );
        assert_eq!(
            chart_api::parse_track_isrc(positional),
            Err(FeedError::Malformed)
        );
    }
    assert_eq!(chart_api::parse_chart(br#"{"data":[]}"#), Ok(vec![]));
    let partial =
        br#"{"data":[{"id":1,"title":"T"},{"id":2,"title":" T2 ","artist":{"name":"A"}}]}"#;
    assert_eq!(
        names(&chart_api::parse_chart(partial).unwrap()),
        [(2, "A", "T2")]
    );
}

#[test]
fn chart_api_stops_at_the_cap_in_source_order() {
    let rows: Vec<String> = (1..=201)
        .map(|i| format!(r#"{{"id":{i},"title":"T{i}","artist":{{"name":"A"}}}}"#))
        .collect();
    let body = format!(r#"{{"data":[{}]}}"#, rows.join(","));
    let entries = chart_api::parse_chart(body.as_bytes()).unwrap();
    assert_eq!(entries.len(), MAX_CHART);
    assert_eq!(names(&entries)[MAX_CHART - 1], (200, "A", "T200"));
}

#[test]
fn rss_chart_lists_songs_in_order() {
    let entries = rss_chart::parse(RSS.as_bytes()).unwrap();
    assert_eq!(entries.len(), 10);
    assert_eq!(
        names(&entries)[0],
        (1, "Mariah Carey", "All I Want for Christmas Is You")
    );
    assert_eq!(
        names(&entries)[8],
        (9, "KAROL G, Judeline & rusowsky", "BbY WOW")
    );
    assert!(entries
        .iter()
        .all(|e| e.isrc.is_none() && e.recording_mbid.is_none()));
    let other = br#"{"feed":{"results":[{"artistName":"A","name":"B","kind":"albums"},
        {"artistName":"A","name":"B","kind":null},{"artistName":"A","name":"B"}]}}"#;
    assert_eq!(rss_chart::parse(other), Ok(vec![]));
}

#[test]
fn rss_and_html_charts_stop_at_the_cap() {
    let song = r#"{"artistName":"A","name":"T","kind":"songs"}"#;
    let rss = format!(
        r#"{{"feed":{{"results":[{}]}}}}"#,
        vec![song; 201].join(",")
    );
    let rows: String = (1..=201)
        .map(|i| format!("<tr><td>{i}</td><td>A - T</td></tr>"))
        .collect();
    let html = format!("<tbody>{rows}</tbody>");
    for parsed in [rss_chart::parse(rss.as_bytes()), html_chart::parse(&html)] {
        let entries = parsed.unwrap();
        assert_eq!((entries.len(), entries[199].position), (MAX_CHART, 200));
    }
}

#[test]
fn html_chart_reads_position_artist_and_title() {
    let entries = html_chart::parse(HTML).unwrap();
    assert_eq!(entries.len(), 10);
    assert_eq!(
        names(&entries)[..3],
        [
            (1, "Mariah Carey", "All I Want for Christmas Is You"),
            (2, "Wham!", "Last Christmas"),
            (3, "Justice", "Flower In A Hurricane"),
        ]
    );
    assert_eq!(names(&entries)[6], (7, "KAROL G", "BbY WOW"));
    let row = "<tbody><tr><td>12</td><td><b>Simon &amp; Garfunkel</b> - Mrs.&nbsp;Robinson &#8211; Live &x;</td></tr>\
               <tr><td>x</td><td>A - B</td></tr><tr><td>3</td><td>no dash</td></tr></tbody>";
    assert_eq!(
        names(&html_chart::parse(row).unwrap()),
        [(12, "Simon & Garfunkel", "Mrs. Robinson – Live &x;")]
    );
    for no_body in ["<table></table>", "<script><tbody></script>", "<tbody-x>"] {
        assert_eq!(html_chart::parse(no_body), Err(FeedError::Malformed));
    }
    // Markup is tokenized, not split as strings.
    let html = r#"<!-- <tbody></tbody> --><table><tbody>
        <tr><th scope="row">12</th><td>+3</td>
            <td><a title="Tour > dates">A - B</a> - <a class='t'>Song (w/ Guests)</a> (w/ <a>C</a>)</td></tr>
        <tr><td>4</td><td><a><b>Sigur</b> R&#xF3;s</a> - <a>Hopp&#X00ED;polla</a></td></tr>
    </tbody></table>"#;
    assert_eq!(
        names(&html_chart::parse(html).unwrap()),
        [
            (12, "A - B", "Song (w/ Guests)"),
            (4, "Sigur Rós", "Hoppípolla")
        ]
    );
}

#[test]
fn chart_text_parsers_reject_hostile_input() {
    let big = "a".repeat(MAX_BODY + 1);
    assert_eq!(html_chart::parse(&big), Err(FeedError::Malformed));
    assert_eq!(rss_chart::parse(big.as_bytes()), Err(FeedError::Malformed));
    // A tbody in a script or a longer tag name doesn't count.
    let html = "<script>x='<tbody><tr><td>9</td><td>X - Y</td></tr></tbody>'</SCRIPT >\
                <tbody-x></tbody-x><tbody><tr><td>1</td><td>A&#0; - B</td></tr>\
                <tr><td>2</td><td>A - B&#x1b;</td></tr><tr><td>3</td><td>A - B</td></tr></tbody>";
    assert_eq!(names(&html_chart::parse(html).unwrap()), [(3, "A", "B")]);
    // Rows may omit </tr>; a nested table and a lone link give no row.
    let rows = "<tbody><tr><th>1<td>A - B<tr><th>2<td><a>C - D</a>\
                <tr><td>3</td><td><table><tr><td>9</td><td>X - Y</td></tr></table>E - F</td></tbody>";
    assert_eq!(
        names(&html_chart::parse(rows).unwrap()),
        [(1, "A", "B"), (3, "E", "F")]
    );
    let amps = format!("<tbody><tr><td>1<td>A - {}<tr>", "&".repeat(1 << 17));
    assert_eq!(html_chart::parse(&amps).unwrap()[0].title.len(), 1 << 17);
    let ctl = br#"{"feed":{"results":[{"artistName":"A\u0000","name":"B","kind":"songs"}]}}"#;
    assert_eq!(rss_chart::parse(ctl), Ok(vec![]));
    for positional in [
        &br#"[[[["A","B","songs"]]]]"#[..],
        br#"{"feed":[[["A","B","songs"]]]}"#,
        br#"{"feed":{"results":[["A","B","songs"]]}}"#,
        br#"{"feed":{"results":[],"results":[]}}"#,
        br#"{"feed":{"results":{}}}"#,
        br#"{"feed":{}}"#,
    ] {
        assert_eq!(rss_chart::parse(positional), Err(FeedError::Malformed));
    }
    assert_eq!(rss_chart::parse(br#"{"feed":{"results":[]}}"#), Ok(vec![]));
}

#[test]
fn ids_are_validated() {
    assert!(is_mbid(DM) && !is_mbid(&DM.to_uppercase()) && !is_mbid(&DM[1..]));
    assert!(is_isrc("USQX92602558") && is_isrc("GBAYE0601498"));
    assert!(!is_isrc("usqx92602558") && !is_isrc("US-QX9-26-02558") && !is_isrc("USQX9260255X"));
}
