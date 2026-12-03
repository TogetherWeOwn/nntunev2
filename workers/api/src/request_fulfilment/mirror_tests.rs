use nntune_music_source::matching::fold;

use super::mirror::{
    artist_pattern, artist_title_sql, isrc_sql, recording_hints_sql, FOLD_FROM, FOLD_TO,
    RELEASE_HINTS_SQL,
};

#[test]
fn artist_pattern_escapes_wildcards_and_loosens_quotes_dashes_and_spaces() {
    assert_eq!(artist_pattern("  50% _Off\\  "), "50\\%%\\_Off\\\\");
    assert_eq!(artist_pattern("Guns N\u{2019} Roses"), "Guns%N_%Roses");
    assert_eq!(artist_pattern("Jay-Z \"x\""), "Jay_Z%_x_");
    assert_eq!(artist_pattern("A\u{2013}ha"), "A_ha");
    assert_eq!(artist_pattern(" \t "), "");
}

#[test]
fn sql_title_fold_maps_the_same_characters_as_the_matcher() {
    let (from, to): (Vec<char>, Vec<char>) =
        (FOLD_FROM.chars().collect(), FOLD_TO.chars().collect());
    assert_eq!(from.len(), to.len());
    for (f, t) in from.iter().zip(&to) {
        assert_eq!(fold(&f.to_string()), t.to_string(), "{f:?}");
    }
}

#[test]
fn every_lookup_is_bound_and_bounded() {
    for sql in [recording_hints_sql(), isrc_sql(), artist_title_sql()] {
        assert!(sql.contains("LIMIT 20) AS isrcs"), "{sql}");
    }
    assert!(RELEASE_HINTS_SQL.contains("WHERE r.mbid = $1::text::uuid"));
    assert!(recording_hints_sql().contains("WHERE rec.mbid = $1::text::uuid"));
    assert!(isrc_sql().ends_with("WHERE i.isrc = $1 ORDER BY rec.mbid LIMIT $2"));
    let text = artist_title_sql();
    for needle in [
        "name ILIKE $1",
        "LIMIT 20)",
        "LIMIT 1000)",
        "= $2",
        "$3, $4",
        "LIMIT $5",
    ] {
        assert!(text.contains(needle), "{needle}: {text}");
    }
    assert!(
        !text.contains("rec.title ILIKE"),
        "the title is compared folded, not as a pattern"
    );
}
