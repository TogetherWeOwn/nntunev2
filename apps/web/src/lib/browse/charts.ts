import { playId } from '../catalogue/play.js';
import type { ChartPeriod, ChartTrack } from '../catalogue/client.js';
import type { TrackRow } from '../ui/track-table.js';

/** The chart's period from `?period=`; anything but `day` is the weekly chart. */
export const chartPeriod = (url: { searchParams: Pick<URLSearchParams, 'get'> }): ChartPeriod => (url.searchParams.get('period') === 'day' ? 'day' : 'week');

/** One table row per chart row, in rank order; the table numbers them. */
export const songRows = (items: readonly ChartTrack[]): TrackRow[] => items.map(({ rank, track }) => ({
	key: String(rank),
	id: playId(track),
	recordingMbid: track.mbid,
	title: track.title,
	artist: track.artist,
	...(track.artist_mbid && { artistHref: `/artist/${track.artist_mbid}`, artistMbid: track.artist_mbid }),
	album: track.release,
	...(track.release_mbid && { albumHref: `/album/${track.release_mbid}` }),
	artUrl: track.art_url,
	durationMs: track.duration_ms,
	playable: track.available
}));
