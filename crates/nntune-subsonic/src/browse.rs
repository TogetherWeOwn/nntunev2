//! The browse requests a production mount can answer by paging its database. They are read with
//! the endpoints' own request parsers, so a read and the endpoint that renders it never disagree.

use crate::app::{merge_query, MAX_BODY_BYTES};
use crate::endpoints::{album_list_request, search_request, Params};
use crate::routes::{route_request, Route};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Window {
    pub offset: usize,
    pub count: usize,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AlbumList {
    pub list_type: String,
    pub size: usize,
    pub offset: usize,
    pub from_year: Option<i64>,
    pub to_year: Option<i64>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Search {
    pub query: String,
    pub artists: Window,
    pub albums: Window,
    pub songs: Window,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum BrowseRead {
    /// `getArtists` and `getIndexes`.
    Artists,
    Artist(String),
    Album(String),
    AlbumList(AlbumList),
    Search(Search),
    ScanCount,
}

/// The read behind a request, or `None` for every other route and for any request the endpoint
/// would refuse before reading anything.
pub fn browse_read(method: &str, path: &str, query: &str, body: &str) -> Option<BrowseRead> {
    if method == "POST" && body.len() > MAX_BODY_BYTES {
        return None;
    }
    let Route::Endpoint(name) = route_request(method, path) else {
        return None;
    };
    let params = Params::parse(&merge_query(method, query, body));
    if !params.get_all("p").is_empty() {
        return None;
    }
    let id = |params: &Params| {
        params
            .get("id")
            .filter(|id| !id.is_empty())
            .map(str::to_owned)
    };
    match name {
        "getArtists" | "getIndexes" => Some(BrowseRead::Artists),
        "getArtist" => id(&params).map(BrowseRead::Artist),
        "getAlbum" => id(&params).map(BrowseRead::Album),
        "getScanStatus" => Some(BrowseRead::ScanCount),
        "getAlbumList2" => {
            let request = album_list_request(&params).ok()?;
            Some(BrowseRead::AlbumList(AlbumList {
                list_type: request.list_type.to_owned(),
                size: request.size,
                offset: request.offset,
                from_year: request.from_year,
                to_year: request.to_year,
            }))
        }
        "search3" => {
            let request = search_request(&params).ok()?;
            let window = |window: crate::endpoints::Window| Window {
                offset: window.offset,
                count: window.count,
            };
            Some(BrowseRead::Search(Search {
                query: request.query.to_owned(),
                artists: window(request.artists),
                albums: window(request.albums),
                songs: window(request.songs),
            }))
        }
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_follow_the_endpoint_parsers_and_refusals_fall_back() {
        let read = |path, query| browse_read("GET", path, query, "");
        assert_eq!(
            read("/rest/getScanStatus.view", ""),
            Some(BrowseRead::ScanCount)
        );
        assert_eq!(
            read("/rest/getIndexes", "f=json"),
            Some(BrowseRead::Artists)
        );
        assert_eq!(read("/rest/getAlbum", ""), None);
        assert_eq!(
            read("/rest/getAlbum", "id=a1"),
            Some(BrowseRead::Album("a1".into()))
        );
        assert_eq!(read("/rest/getAlbumList2", "type=newest&size=0"), None);
        assert_eq!(read("/rest/getAlbumList2", "type=byYear&fromYear=1"), None);
        assert_eq!(read("/rest/getSong", "id=a1"), None);
        assert_eq!(read("/rest/search3", "p=x"), None);
        assert_eq!(read("/rest/search3", "query=x&songCount=501"), None);
    }

    #[test]
    fn an_empty_search_asks_for_the_whole_catalogue_by_page() {
        let read = browse_read(
            "POST",
            "/rest/search3",
            "u=a",
            "query=%22%22&size=40&albumOffset=80&songCount=5",
        );
        let Some(BrowseRead::Search(search)) = read else {
            panic!("search3 is a browse read");
        };
        assert_eq!(search.query, "");
        assert_eq!(
            search.artists,
            Window {
                offset: 0,
                count: 40
            }
        );
        assert_eq!(
            search.albums,
            Window {
                offset: 80,
                count: 40
            }
        );
        assert_eq!(
            search.songs,
            Window {
                offset: 0,
                count: 5
            }
        );
    }
}
