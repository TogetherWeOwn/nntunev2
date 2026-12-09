//! Query tags: `artist:`, `album:`, `track:`, `genre:`, `label:`, `year:` and `tag:new` inside `q`.

/// What the tags of a query ask for. A word that is not a well-formed tag
/// (`foo:bar`, `year:97`, `artist:`) stays free text, so no query is refused
/// for its tags.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Filters {
    pub artist: Option<String>,
    pub album: Option<String>,
    pub track: Option<String>,
    /// The whole name of an artist's MusicBrainz genre.
    pub genre: Option<String>,
    /// The whole name of a label that released the album.
    pub label: Option<String>,
    /// `year:YYYY` or `year:YYYY-YYYY`, inclusive.
    pub years: Option<(i16, i16)>,
    /// `tag:new`: released this calendar year. The mirror keeps only a year, so
    /// this widens beyond "the last two weeks" until it holds a release date.
    pub new: bool,
}

impl Filters {
    pub fn is_empty(&self) -> bool {
        *self == Self::default()
    }

    /// Only an artist's name and genres say anything about an artist.
    pub(super) fn fits_artists(&self) -> bool {
        self.album.is_none()
            && self.track.is_none()
            && self.label.is_none()
            && self.years.is_none()
            && !self.new
    }

    /// A track title says nothing about an album.
    pub(super) fn fits_albums(&self) -> bool {
        self.track.is_none()
    }

    /// A year, genre or label alone would probe every recording in the mirror,
    /// which takes seconds; tracks need a word, a name or a title to start from.
    pub(super) fn fits_tracks(&self, text: &str) -> bool {
        let broad =
            self.years.is_some() || self.new || self.genre.is_some() || self.label.is_some();
        !broad
            || !text.is_empty()
            || self.artist.is_some()
            || self.album.is_some()
            || self.track.is_some()
    }

    /// Take the tags out of `q`; the rest, single-spaced, is the free text.
    pub(super) fn split(q: &str) -> (Self, String) {
        let mut filters = Self::default();
        let mut text: Vec<&str> = Vec::new();
        let mut rest = q.trim_start();
        while !rest.is_empty() {
            let (word, after) = rest.split_once(' ').unwrap_or((rest, ""));
            rest = match filters.take_tag(rest) {
                Some(after) => after,
                None => {
                    text.push(word);
                    after
                }
            };
            rest = rest.trim_start();
        }
        (filters, text.join(" "))
    }

    /// Read one tag from the start of `rest`; the text after it, or `None` when
    /// `rest` does not open with a usable tag.
    fn take_tag<'a>(&mut self, rest: &'a str) -> Option<&'a str> {
        let (key, value) = rest.split_once(':')?;
        let key = key.to_ascii_lowercase();
        if key == "tag" {
            let (word, after) = value.split_once(' ').unwrap_or((value, ""));
            return word.eq_ignore_ascii_case("new").then(|| {
                self.new = true;
                after
            });
        }
        let slot = match key.as_str() {
            "artist" => &mut self.artist,
            "album" => &mut self.album,
            "track" => &mut self.track,
            "genre" => &mut self.genre,
            "label" => &mut self.label,
            "year" if self.years.is_none() => {
                let (word, after) = value.split_once(' ').unwrap_or((value, ""));
                self.years = Some(years(word)?);
                return Some(after);
            }
            _ => return None,
        };
        let (name, after) = match value.strip_prefix('"') {
            Some(quoted) => {
                let (name, after) = quoted.split_once('"')?;
                (
                    name.trim(),
                    after
                        .strip_prefix(' ')
                        .or(after.is_empty().then_some(after))?,
                )
            }
            None => value.split_once(' ').unwrap_or((value, "")),
        };
        if slot.is_some() || !name.chars().any(char::is_alphanumeric) {
            return None;
        }
        *slot = Some(name.to_owned());
        Some(after)
    }
}

fn years(value: &str) -> Option<(i16, i16)> {
    let year = |s: &str| {
        (s.len() == 4 && s.bytes().all(|b| b.is_ascii_digit()))
            .then(|| s.parse::<i16>().ok())
            .flatten()
            .filter(|y| *y >= 1000)
    };
    let (from, to) = value.split_once('-').unwrap_or((value, value));
    let (from, to) = (year(from)?, year(to)?);
    (from <= to).then_some((from, to))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn split(q: &str) -> (Filters, String) {
        Filters::split(q)
    }

    #[test]
    fn tags_leave_the_rest_as_text() {
        let (filters, text) = split("artist:radiohead track:creep");
        assert_eq!(filters.artist.as_deref(), Some("radiohead"));
        assert_eq!(filters.track.as_deref(), Some("creep"));
        assert_eq!(text, "");
        let (filters, text) = split("lover TAG:New Artist:\"Taylor Swift\" year:2019 live");
        assert_eq!(filters.artist.as_deref(), Some("Taylor Swift"));
        assert_eq!((filters.years, filters.new), (Some((2019, 2019)), true));
        assert_eq!(text, "lover live");
        let (filters, text) = split("year:1990-1999 album:\"ok computer\"");
        assert_eq!(filters.years, Some((1990, 1999)));
        assert_eq!(filters.album.as_deref(), Some("ok computer"));
        assert_eq!(text, "");
    }

    #[test]
    fn genre_and_label_take_a_word_or_a_quoted_name() {
        let (filters, text) = split("genre:\"Hip Hop\" label:warp lover");
        assert_eq!(filters.genre.as_deref(), Some("Hip Hop"));
        assert_eq!(filters.label.as_deref(), Some("warp"));
        assert_eq!(text, "lover");
        let (filters, text) = split("GENRE:post-punk");
        assert_eq!(filters.genre.as_deref(), Some("post-punk"));
        assert_eq!(text, "");
    }

    #[test]
    fn what_is_not_a_tag_stays_text() {
        for q in [
            "foo:bar",
            "genre:",
            "label:\"\"",
            "artist:",
            "artist:\"\"",
            "artist:\" \"",
            "artist:!!",
            "artist:\"open",
            "artist:\"a\"b",
            "year:97",
            "year:19970",
            "year:1999-1990",
            "year:1990-",
            "year:0999",
            "year:abcd",
            "tag:old",
            "tag:newer",
            "xartist:a",
            "what:is:this",
            ":",
        ] {
            let (filters, text) = split(q);
            assert!(filters.is_empty(), "{q}");
            assert_eq!(text, q, "{q}");
        }
    }

    #[test]
    fn a_repeated_tag_keeps_the_first_and_the_rest_as_text() {
        let (filters, text) = split("artist:a artist:b year:2000 year:2001 tag:new tag:new");
        assert_eq!(filters.artist.as_deref(), Some("a"));
        assert_eq!(filters.years, Some((2000, 2000)));
        assert!(filters.new);
        assert_eq!(text, "artist:b year:2001");
    }

    #[test]
    fn a_quoted_value_may_hold_spaces_and_colons() {
        let (filters, text) = split("track:\"a b: c\" rest");
        assert_eq!(filters.track.as_deref(), Some("a b: c"));
        assert_eq!(text, "rest");
    }

    #[test]
    fn kinds_a_tag_narrows() {
        let tags = |q| split(q).0;
        let artist = tags("artist:a");
        assert!(artist.fits_artists() && artist.fits_albums() && artist.fits_tracks(""));
        let track = tags("artist:a track:b");
        assert!(!track.fits_artists() && !track.fits_albums() && track.fits_tracks(""));
        let genre = tags("genre:rock");
        assert!(genre.fits_artists() && genre.fits_albums() && !genre.fits_tracks(""));
        assert!(genre.fits_tracks("creep") && tags("genre:rock artist:a").fits_tracks(""));
        let label = tags("label:warp");
        assert!(!label.fits_artists() && label.fits_albums() && !label.fits_tracks(""));
        let year = tags("year:2000");
        assert!(!year.fits_artists() && year.fits_albums() && !year.fits_tracks(""));
        assert!(year.fits_tracks("creep"));
        assert!(tags("").fits_tracks(""));
    }
}
