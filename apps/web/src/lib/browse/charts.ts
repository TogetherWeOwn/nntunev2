import { creditFields, playId } from '../catalogue/play.js';
import type { CatalogueTrack, ChartPeriod, ChartTrack } from '../catalogue/client.js';
import { preserveOwner, type Owned } from '../listener/ownership.js';
import type { TrackRow } from '../ui/track-table.js';

export const chartPeriod = (url: { searchParams: Pick<URLSearchParams, 'get'> }): ChartPeriod => (url.searchParams.get('period') === 'day' ? 'day' : 'week');

export function songRows(items: readonly ChartTrack<Owned<CatalogueTrack>>[]): Owned<TrackRow>[];
export function songRows(items: readonly ChartTrack[]): TrackRow[];
export function songRows(items: readonly ChartTrack[]): TrackRow[] {
	return items.map(({ rank, track }) => {
		const row: TrackRow = {
			key: String(rank),
			id: playId(track),
			recordingMbid: track.mbid,
			title: track.title,
			...creditFields(track),
			album: track.release,
			...(track.release_mbid && { albumHref: `/album/${track.release_mbid}` }),
			artUrl: track.art_url,
			durationMs: track.duration_ms,
			playable: track.available
		};
		return preserveOwner(track, row);
	});
}
