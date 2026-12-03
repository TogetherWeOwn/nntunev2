//! Super-admin settings for the popular-tracks auto-feed. The defaults are
//! inert: the master switch is off.

use crate::is_mbid;
use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Source {
    ChartApi,
    RssChart,
    HtmlChart,
    ArtistTop,
    ScrobbleChart,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SourceSetting {
    pub source: Source,
    pub enabled: bool,
    /// Lowercase ISO 3166 codes or `global`; empty when not regional.
    pub countries: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Settings {
    pub enabled: bool,
    pub sources: Vec<SourceSetting>,
    pub tracks_per_run: u32,
    pub daily_cap: u32,
    pub full_album: bool,
    /// Artist MBIDs. Names are resolved to MBIDs when entered, so a
    /// spelling or Unicode variant can't slip past.
    pub blocked_artists: Vec<String>,
    /// Genre MBIDs, applied by the parser that reads tags.
    pub blocked_genres: Vec<String>,
}

impl Default for Settings {
    fn default() -> Self {
        let on = |source: Source, countries: &[&str]| SourceSetting {
            source,
            enabled: source != Source::ScrobbleChart,
            countries: countries.iter().map(|c| c.to_string()).collect(),
        };
        Self {
            enabled: false,
            sources: vec![
                on(Source::ChartApi, &[]),
                on(Source::RssChart, &["us"]),
                on(Source::HtmlChart, &["global", "us"]),
                on(Source::ArtistTop, &[]),
                on(Source::ScrobbleChart, &[]),
            ],
            tracks_per_run: 10,
            daily_cap: 25,
            full_album: false,
            blocked_artists: Vec::new(),
            blocked_genres: Vec::new(),
        }
    }
}

/// Assigned ISO 3166-1 alpha-2 codes, two letters each (from tzdata).
const ISO_3166: &str = concat!(
    "adaeafagaialamaoaqarasatauawaxazbabbbdbebfbgbhbibjblbmbnbobqbrbsbtbvbwbybzcacccdcfcgchci",
    "ckclcmcncocrcucvcwcxcyczdedjdkdmdodzeceeegeheresetfifjfkfmfofrgagbgdgegfggghgiglgmgngpgq",
    "grgsgtgugwgyhkhmhnhrhthuidieiliminioiqirisitjejmjojpkekgkhkikmknkpkrkwkykzlalblclilklrls",
    "ltlulvlymamcmdmemfmgmhmkmlmmmnmompmqmrmsmtmumvmwmxmymznancnenfngninlnonpnrnunzompapepfpg",
    "phpkplpmpnprpsptpwpyqarerorsrurwsasbscsdsesgshsisjskslsmsnsosrssstsvsxsysztctdtftgthtjtk",
    "tltmtntotrtttvtwtzuaugumusuyuzvavcvevgvivnvuwfwsyeytzazmzw",
);

impl Source {
    /// Regional sources read one chart per configured country.
    pub fn regional(self) -> bool {
        matches!(self, Source::RssChart | Source::HtmlChart)
    }
}

/// True when `items` has a repeat.
fn repeats<T: PartialEq>(items: &[T]) -> bool {
    (1..items.len()).any(|i| items[..i].contains(&items[i]))
}

impl Settings {
    pub fn validate(&self) -> Result<(), &'static str> {
        let code = |c: &String| ISO_3166.as_bytes().chunks(2).any(|k| k == c.as_bytes());
        let countries = |s: &SourceSetting| {
            let valid = s.countries.iter().all(|c| c == "global" || code(c));
            let sized = match s.source.regional() {
                true => !s.enabled || (1..=50).contains(&s.countries.len()),
                false => s.countries.is_empty(),
            };
            valid && sized && !repeats(&s.countries)
        };
        let sources: Vec<_> = self.sources.iter().map(|s| s.source).collect();
        let lists = [&self.blocked_artists, &self.blocked_genres];
        let mbids = |l: &&Vec<String>| l.len() <= 500 && l.iter().all(|m| is_mbid(m));
        match () {
            _ if repeats(&sources) => Err("duplicate source"),
            _ if !self.sources.iter().all(countries) => Err("invalid countries for a source"),
            _ if !(1..=100).contains(&self.tracks_per_run) => Err("tracks per run out of range"),
            _ if self.daily_cap > 1_000 => Err("daily cap out of range"),
            _ if !lists.iter().all(mbids) => Err("blocklists take at most 500 MBIDs"),
            _ => Ok(()),
        }
    }

    /// Whether a chart is on: a regional source needs one of its countries
    /// and any other source none.
    pub fn allows(&self, source: Source, country: Option<&str>) -> bool {
        let region = |s: &SourceSetting| match country {
            Some(c) => source.regional() && s.countries.iter().any(|k| k == c),
            None => !source.regional(),
        };
        let on = |s: &&SourceSetting| s.source == source && s.enabled;
        self.sources.iter().filter(on).any(region)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const MBID: &str = "8538e728-ca0b-4321-b7e5-cff6565dd4c0";

    /// The first `n` assigned codes, all distinct and valid.
    fn codes(n: usize) -> Vec<String> {
        let codes = ISO_3166.as_bytes().chunks(2).take(n);
        codes
            .map(|c| String::from_utf8_lossy(c).into_owned())
            .collect()
    }

    #[test]
    fn defaults_are_inert_and_valid() {
        use Source::*;
        let s = Settings::default();
        assert!(!s.enabled && !s.full_album);
        assert_eq!((s.tracks_per_run, s.daily_cap), (10, 25));
        let on = s.sources.iter().filter(|x| x.enabled);
        let on: Vec<_> = on.map(|x| x.source).collect();
        assert_eq!(on, [ChartApi, RssChart, HtmlChart, ArtistTop]);
        assert_eq!(s.validate(), Ok(()));
        let json = serde_json::to_string(&s).unwrap();
        assert!(json.contains(r#""source":"scrobble_chart","enabled":false"#));
        assert_eq!(serde_json::from_str::<Settings>(&json).unwrap(), s);
    }

    #[test]
    fn validate_rejects_bad_settings_and_accepts_the_limits() {
        let bad: [fn(&mut Settings); 14] = [
            |s| s.sources.push(s.sources[0].clone()),
            |s| s.sources[1].countries.push("USA".into()),
            |s| s.sources[1].countries.push("Us".into()),
            |s| s.sources[1].countries.push("zz".into()),
            |s| s.sources[1].countries.push("us".into()),
            |s| s.sources[1].countries = codes(51),
            |s| s.sources[1].countries.clear(),
            |s| s.sources[0].countries.push("us".into()),
            |s| s.tracks_per_run = 0,
            |s| s.tracks_per_run = 101,
            |s| s.daily_cap = 1_001,
            |s| s.blocked_artists = vec!["Some Artist".into()],
            |s| s.blocked_genres = vec![MBID.into(); 501],
            |s| s.blocked_artists = vec![MBID.into(); 501],
        ];
        for (i, edit) in bad.into_iter().enumerate() {
            let mut s = Settings::default();
            edit(&mut s);
            assert!(s.validate().is_err(), "case {i}");
        }
        let mut s = Settings::default();
        (s.tracks_per_run, s.daily_cap) = (100, 1_000);
        s.blocked_genres = vec![MBID.into(); 500];
        s.blocked_artists = vec![MBID.into(); 500];
        s.sources[1].countries = codes(50);
        assert_eq!(s.validate(), Ok(()));
        // A disabled regional source may have no countries.
        (s.sources[1].enabled, s.sources[1].countries) = (false, Vec::new());
        assert_eq!(s.validate(), Ok(()));
    }

    #[test]
    fn allows_only_enabled_sources_and_countries() {
        let s = Settings::default();
        assert!(s.allows(Source::RssChart, Some("us")));
        assert!(s.allows(Source::HtmlChart, Some("global")));
        assert!(s.allows(Source::ChartApi, None));
        assert!(!s.allows(Source::RssChart, Some("gb")));
        assert!(!s.allows(Source::HtmlChart, None));
        assert!(!s.allows(Source::ChartApi, Some("us")));
        assert!(!s.allows(Source::ScrobbleChart, None));
        let mut off = Settings::default();
        off.sources[0].enabled = false;
        assert!(!off.allows(Source::ChartApi, None));
    }
}
