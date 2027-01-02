import type { PickedId } from '../catalogue/ids.js';
import { describe, expect, it } from 'vitest';
import { parseDaylist } from '../catalogue/daylist.js';
import { parseAlbum, parseArtist, parseSearch, parseTrack, parseTrackChart } from '../catalogue/client.js';
import { parseMixes } from '../catalogue/mixes-client.js';
import { enqueueNext, enqueueTracks, playAll, playCollection, playTracks } from '../catalogue/play.js';
import { continueWithRadio, smartShuffle, startRadio } from '../catalogue/radio.js';
import { albumSeed, artistSeed, playlistRadioAction, radioAction, smartShuffleAction, songRadio, trackSeed } from '../catalogue/radio-actions.js';
import { catalogueRow } from '../catalogue/track-rows.js';
import { addRowsToQueue, playRowCollection, playRows } from '../library/play-rows.js';
import type { AppPlayer } from '../player/appPlayerContext.js';
import type { GrantGatedTransportElement } from '../player/mediaController.js';
import type { TrackRow } from '../ui/track-table.js';
import { createTestListener } from './testing.js';

function rejectUnownedDaylist3337(player: AppPlayer) {
	const rawDaylist = parseDaylist({ title: 'Morning', tracks: [] });
	// @ts-expect-error unowned CatalogueTrack[] cannot be passed to playAll
	void playAll(player, rawDaylist.tracks);
	// @ts-expect-error unowned CatalogueTrack[] cannot be passed to playCollection
	void playCollection(player, rawDaylist.tracks, false);
	// @ts-expect-error unowned CatalogueTrack[] cannot be passed to enqueueTracks
	void enqueueTracks(player, rawDaylist.tracks);
	// @ts-expect-error unowned CatalogueTrack[] cannot be passed to enqueueNext
	void enqueueNext(player, rawDaylist.tracks);
}

function rejectUnownedAlbumAndMix3348(player: AppPlayer) {
	const rawAlbum = parseAlbum({ album: { mbid: '11111111-1111-4111-8111-111111111111', title: 'A' }, tracks: [] });
	const rawMixes = parseMixes({ mixes: [] });
	// @ts-expect-error unowned album cannot construct a radio seed
	void albumSeed(rawAlbum.album);
	// @ts-expect-error unowned mix tracks cannot be played
	void playAll(player, rawMixes.mixes[0]!.tracks);
	// @ts-expect-error raw radio seed object cannot start radio
	void startRadio(player, [{ kind: 'album', mbid: rawAlbum.album.mbid }], rawAlbum.album.title);
}

function rejectMissingAutoplayOwner3355(player: AppPlayer) {
	// @ts-expect-error missing ListenerOwner fails type check
	void continueWithRadio(player, undefined, ['11111111-1111-4111-8111-111111111111'], 'key');
}

function rejectGrantGatedPause3361(transportAudio: GrantGatedTransportElement) {
	// @ts-expect-error GrantGatedTransportElement omits pause()
	transportAudio.pause();
}

function rejectUnownedCatalogueAndLibrary3362(player: AppPlayer, rawRow: TrackRow) {
	const rawTrack = parseTrack({ mbid: '11111111-1111-4111-8111-111111111111', title: 'T', available: true })!;
	const rawArtist = parseArtist({ artist: { mbid: '11111111-1111-4111-8111-111111111111', name: 'A' }, top_tracks: [] });
	const rawChart = parseTrackChart({ items: [] });
	const rawSearch = parseSearch({ tracks: [] });
	// @ts-expect-error unowned track cannot be played
	void playTracks(player, [rawTrack], rawTrack, 'picked' as PickedId);
	// @ts-expect-error unowned track cannot construct a radio seed
	void trackSeed(rawTrack);
	// @ts-expect-error unowned artist cannot construct a radio seed
	void artistSeed(rawArtist.artist);
	// @ts-expect-error unowned chart tracks cannot be played
	void playAll(player, rawChart.map((row) => row.track));
	// @ts-expect-error unowned search tracks cannot be played
	void playAll(player, rawSearch.tracks);
	// @ts-expect-error unowned TrackRow cannot start songRadio
	songRadio(player)(rawRow);
	// @ts-expect-error unowned TrackRow[] cannot playRows
	void playRows(player, [rawRow]);
	// @ts-expect-error unowned TrackRow[] cannot playRowCollection
	void playRowCollection(player, [rawRow], false);
	// @ts-expect-error unowned TrackRow[] cannot addRowsToQueue
	void addRowsToQueue(player, [rawRow]);
	// @ts-expect-error unowned tracks cannot start smartShuffle
	void smartShuffle(player, [rawTrack]);
	// @ts-expect-error unowned tracks cannot build smartShuffleAction
	void smartShuffleAction(player, [rawTrack]);
	// @ts-expect-error unowned tracks cannot build playlistRadioAction
	void playlistRadioAction(player, [rawTrack], 'Mix');
}

function allowOwnedPageWithoutSessionPassing(player: AppPlayer) {
	const { owner } = createTestListener();
	const rawTrack = parseTrack({ mbid: '11111111-1111-4111-8111-111111111111', title: 'T', available: true })!;
	const ownedTrack = owner.own(rawTrack);
	const ownedRow = catalogueRow(ownedTrack, 0);
	void playCollection(player, [ownedTrack], false);
	void playAll(player, [ownedTrack]);
	void playTracks(player, [ownedTrack], ownedTrack, 'picked' as PickedId);
	void enqueueTracks(player, [ownedTrack]);
	void enqueueNext(player, [ownedTrack]);
	void radioAction(player, 'Go to song radio', [trackSeed(ownedTrack)], ownedTrack.title);
	songRadio(player)(ownedRow);
	void playRows(player, [ownedRow]);
	void playRowCollection(player, [ownedRow], true);
	void addRowsToQueue(player, [ownedRow]);
	void continueWithRadio(player, owner, [ownedTrack.mbid], 'key');
}

describe('compile-time ownership proofs', () => {
	it('rejects all five past bug shapes and accepts owned listener flows', () => {
		expect([
			rejectUnownedDaylist3337,
			rejectUnownedAlbumAndMix3348,
			rejectMissingAutoplayOwner3355,
			rejectGrantGatedPause3361,
			rejectUnownedCatalogueAndLibrary3362,
			allowOwnedPageWithoutSessionPassing
		].every((fn) => typeof fn === 'function')).toBe(true);
	});
});
