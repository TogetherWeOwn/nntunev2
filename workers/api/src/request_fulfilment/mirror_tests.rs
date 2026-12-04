use nntune_music_source::{MatchBasis, MatchOutcome, MbEvidence, MbRecording, ReviewReason};

use super::fixtures::track;
use super::mirror::{
    artist_pattern, artist_title_sql, isrc_sql, judge, recording_hints_sql, RELEASE_HINTS_SQL,
};

#[test]
fn artist_pattern_escapes_wildcards_loosens_punctuation_and_needs_a_selective_run() {
    let p = |a: &str| artist_pattern(a);
    assert_eq!(p("  50% _Off\\  ").as_deref(), Some("50\\%%\\_Off\\\\"));
    assert_eq!(p("Guns N\u{2019} Roses").as_deref(), Some("Guns%N_%Roses"));
    assert_eq!(p("Jay-Z \"x\"").as_deref(), Some("Jay_Z%_x_"));
    assert_eq!(p("Sigur R\u{f3}s").as_deref(), Some("Sigur%R\u{f3}s"));
    assert_eq!(p("Guns N\u{2bc} Roses").as_deref(), Some("Guns%N_%Roses"));
    assert_eq!(p("Rock\u{2bc}n\u{2bc}Roll").as_deref(), Some("Rock_n_Roll"));
    assert_eq!(p("\u{130}stanbul Duo").as_deref(), Some("%stanbul%Duo"));
    for unselective in [
        " \t ",
        "U2",
        "%_%",
        "a-b-c",
        "ab cd",
        "a\u{2bc}b\u{2bc}c",
        "\u{216b}\u{216b}\u{216b}",
        "\u{2460}\u{2461}\u{2462}",
    ] {
        assert_eq!(p(unselective), None, "{unselective:?}");
    }
}

#[test]
fn every_lookup_is_bound_and_a_cut_short_list_is_detectable() {
    for sql in [recording_hints_sql(), isrc_sql(), artist_title_sql()] {
        assert!(sql.contains("DESC, o.isrc LIMIT 20) AS isrcs"), "{sql}");
    }
    assert!(RELEASE_HINTS_SQL.contains("WHERE r.mbid = $1::text::uuid"));
    assert!(recording_hints_sql().contains("WHERE rec.mbid = $1::text::uuid"));
    assert!(isrc_sql().contains("coalesce(o.isrc = $1, false)"));
    assert!(isrc_sql().ends_with("WHERE i.isrc = $1 ORDER BY rec.mbid LIMIT $2 + 1"));
    let text = artist_title_sql();
    for needle in [
        "') ILIKE $1 AND mbid <>",
        "'89ad4ac3-39f7-470e-963a-56509c546377'::uuid ORDER BY mbid LIMIT 21)",
        "LIMIT 1001)",
        "LIMIT $3 + 1)",
        "> 20 OR",
        "> 1000",
        "FROM hits) > $3 OR coalesce(",
        "bool_or(foreign_home) FROM hits), false) AS over",
        "hr.artist_mbid IS DISTINCT FROM rel.artist_mbid AS foreign_home",
        "name ILIKE '%' || $1 || '%' AND btrim(name, '\t\n",
        "translate(rec.title, '\u{212A}\u{0130}\u{02BC}\u{0307}', 'Ki')",
        "coalesce(o.isrc = $4, false)",
    ] {
        assert!(text.contains(needle), "{needle}: {text}");
    }
}

#[test]
fn a_cut_short_list_turns_a_decision_into_review() {
    let source = track("s-1", 1);
    let row = MbRecording {
        recording_mbid: "r-1".into(),
        artist_name: source.artist.clone(),
        title: source.title.clone(),
        length_ms: source.duration_ms,
        isrcs: vec![],
    };
    let text = MbEvidence {
        recordings_for_artist_title: vec![row.clone()],
        ..Default::default()
    };
    let isrc_row = MbRecording {
        isrcs: vec![source.isrc.clone().unwrap().as_str().into()],
        ..row
    };
    let isrc = MbEvidence {
        recordings_for_isrc: vec![isrc_row],
        ..Default::default()
    };
    let review = |r| MatchOutcome::NeedsReview { reasons: vec![r] };
    let matched = |basis| MatchOutcome::RecordingMatch {
        recording_mbid: "r-1".into(),
        basis,
    };
    assert_eq!(
        judge(&source, &text, [false, false]),
        matched(MatchBasis::ArtistTitleLength)
    );
    assert_eq!(
        judge(&source, &text, [false, true]),
        review(ReviewReason::ArtistTitleAmbiguous)
    );
    assert_eq!(
        judge(&source, &text, [true, false]),
        review(ReviewReason::IsrcAmbiguous)
    );
    assert_eq!(
        judge(&source, &isrc, [false, true]),
        matched(MatchBasis::Isrc)
    );
    assert_eq!(
        judge(&source, &isrc, [true, false]),
        review(ReviewReason::IsrcAmbiguous)
    );
}
