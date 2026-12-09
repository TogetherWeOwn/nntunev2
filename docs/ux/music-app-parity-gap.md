# Music-app parity: where the web app stands

NNTune's signed-in web UI is meant to feel like the mainstream desktop and phone music apps: a sidebar for navigation and saved music, a bar that keeps playing while you browse, artwork on everything, and a page for every artist, album and playlist. This page compares what `apps/web` does today with that structure, says what `/library` is for, and lists every gap with the change that closes it.

The comparison is written from our own layout notes, in our own words. No reference-app code, styles, icons, images, names or copy are used (see [guardrails](../guardrails.md)). The file is named for the product category, not a brand, because the clean-room lint bans competitor names in paths.

## What exists today

| Surface | Route | What it is now |
| --- | --- | --- |
| Shell | every signed-in page | Top bar (brand, search box, appearance, account), left rail with Home, Search, Your Library, Favorites, Recent listens, bottom player bar, right panel slot. Light or system theme. |
| Home | `/home` | A greeting, quick-access tiles and shelves (Recently played, Discover your library, Albums, Artists), each with a Show all page. All drawn from the member's own library. |
| Search | `/search` | A text filter over the member's own tracks. Results are plain text lines. No artists, albums or artwork. |
| Your Library | `/library` | A track and album workbench, see below. |
| Favorites, Recently played | `/library/liked`, `/library/recent` | Device-local favorites; the account's last 50 plays in the shared track table. Recent searches live on Search. |
| Requests | `/requests` | A release search box plus a list of the member's requests. Not connected to browsing. |
| Now Playing | `/now-playing` | Full-screen player with lyrics. |
| Queue | a panel on `/library` only | Reachable only from the library page. |
| Artist, Album, Playlist | none | No pages exist. Album cards on Home and Library have nowhere to go. |

## What `/library` is for today

`/library` is the member's tool for working through the tracks the catalogue holds for them: find within loaded tracks, order, group by artist, density, multi-select, bulk add to the queue, favorites reordering, exports, a usage section, and a view of albums and artists. It is a 2,800-line workbench, not a place to keep things. Nothing on it is something the member saved on purpose, which is why it reads as "what is this page for?"

## What it should become

Your Library is what the member saved: albums, artists, playlists and Liked Songs.

- The sidebar shows it as a compact list with artwork, filter chips (Playlists, Albums, Artists) and a sort control. This is the primary surface.
- `/library` is the same list expanded to the full main view, with a grid or list toggle. It holds saved items, playlists and playlist folders.
- The track workbench is retired. `/library/tracks` is New on NNTune, a song list of the newest tracks in the catalogue, and `/library/liked` is Liked Songs. Nothing links to New on NNTune yet.
- Home stays recommendations and recents. Library never shows recommendation shelves.

Saved albums and followed artists live on the account (`/v1/me/library`), with the pinned order; the device keeps a per-account copy only for first paint. Playlists and playlist folders live on the account too (`/v1/me/playlists`), and playlists cannot be pinned.

## Target structure

- **Desktop:** black page, three rounded panes (sidebar, main, optional right panel) with 8 px gaps, a 64 px top bar with a Home button and a wide search field, and a 72 px player bar on the page background. Dark first.
- **Player bar:** now playing with like on the left, shuffle, previous, play, next, repeat and a seek bar with times in the middle, queue, lyrics, volume and full-screen on the right.
- **Phone:** bottom tabs (Home, Search, Library), a floating mini player above them, a full-screen player that expands from it, and one column of content.
- **Rows and cards:** square artwork (round for artists), title and one muted line, a play button that appears on hover, a playing marker on the current item.
- **Not in the catalogue:** wherever a play button would sit for something we do not hold, a Request button sits in the same place.

## Gaps

| # | Gap | Closed by |
| --- | --- | --- |
| G1 | Light or system theme by default; spec is dark first | Shell PR |
| G2 | Panes are flat and edge to edge, with no gaps or rounding; player bar is not on the page background | Shell PR |
| G3 | Sidebar has no Your Library list with artwork, chips or sort | Shell PR |
| G4 | Top bar has no Home button, and search placeholder promises only "your library" | Shell PR |
| G5 | Phone: tab bar has four tabs including Favorites, mini player is not a floating card, library page is a raw control dump | Shell PR |
| G6 | No album page | Album PR |
| G7 | No artist page (hero, popular tracks, discography) | Artist PR |
| G8 | Search only filters owned tracks as text; no artists, albums or tracks sections, no browse | Search PR |
| G9 | No Request button on anything not in the catalogue | Album, Artist and Search PRs |
| G10 | No playlist page and no way to create or edit a playlist | Playlist PR |
| G11 | `/library` is a workbench, not saved items | Library PR |
| G12 | Queue is only reachable from `/library` | Queue PR |
| G13 | Requests page is a separate form, unrelated to browsing | Requests PR |
| G14 | Now Playing has no right-panel form, so browsing and lyrics cannot sit side by side | Now Playing PR |
| G15 | No keyboard shortcut help for the new surfaces, no context menu on rows | later |
| G16 | Browse-all has charts, New and trending and New on NNTune tiles; genre and mood tiles stay off until the licence decision (see guardrails) | Browse PR; genres later |
| G17 | No "fans also like", "appears on" or About sections (need ListenBrainz and Wikipedia data and attribution) | later |
| G18 | No server-side saved albums or artists, so they do not sync across devices (playlists do) | needs API |
| G19 | No sidebar resize or collapse | later |
| G20 | No drag to reorder the queue (playlists reorder) | later |

## Data the screens depend on

Search, artist and album pages read the catalogue routes the backend work adds (`/v1/search`, `/v1/artists/{mbid}`, `/v1/release-groups/{mbid}`), each item carrying an `available` flag. A single typed client file wraps them, so screens are built against mocks and switched on without touching the screens.
