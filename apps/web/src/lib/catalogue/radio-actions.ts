import { claimPlay } from '../latest.js';
import type { MenuAction } from '../interactions/context-menu.js';
import { deriveOwned, ownerOf, ownerOfItem, type ListenerOwner, type Owned } from '../listener/ownership.js';
import type { AppPlayer } from '../player/appPlayerContext.js';
import type { CatalogueAlbum, CatalogueArtist } from './client.js';
import type { TrackRow } from '../ui/track-table.js';
import { recordingIds } from '../library/playlist-rows.js';
import type { OwnedTrack } from './play.js';
import type { OwnedRadioSeed } from './radio.js';

export const albumSeed = (album: Owned<CatalogueAlbum>): OwnedRadioSeed =>
	deriveOwned(album, { kind: 'album' as const, mbid: album.mbid });

export const artistSeed = (artist: Owned<CatalogueArtist>): OwnedRadioSeed =>
	deriveOwned(artist, { kind: 'artist' as const, mbid: artist.mbid });

export const trackSeed = (track: OwnedTrack): OwnedRadioSeed =>
	deriveOwned(track, { kind: 'track' as const, mbid: track.mbid });

export const radioAction = (player: AppPlayer, label: string, seeds: readonly OwnedRadioSeed[], name: string): MenuAction => ({
	label,
	run: () => {
		const owner = ownerOf(seeds);
		if (!owner || !owner.ensureCurrent()) return;
		const current = claimPlay();
		void import('./radio.js').then((radio) => {
			if (current() && owner.isCurrent()) void radio.startRadio(player, seeds, name, current);
		});
	}
});

export const smartShuffleAction = (player: AppPlayer, songs: readonly OwnedTrack[]): MenuAction => ({
	label: 'Smart Shuffle',
	run: () => {
		const owner = ownerOf(songs);
		if (!owner || !owner.ensureCurrent()) return;
		const current = claimPlay();
		void import('./radio.js').then((radio) => {
			if (current() && owner.isCurrent()) void radio.smartShuffle(player, songs, current);
		});
	}
});

export const enhanceAction = (owner: ListenerOwner, id: string): MenuAction => ({
	label: 'Enhance',
	run: () => {
		if (!owner.ensureCurrent()) return;
		void import('./radio.js').then((radio) => {
			if (owner.isCurrent()) void radio.enhancePlaylist(owner, id);
		});
	}
});

export const playlistRadioAction = (player: AppPlayer, songs: readonly OwnedTrack[], name: string): MenuAction => ({
	label: 'Start playlist radio',
	run: () => {
		const owner = ownerOf(songs);
		if (!owner || !owner.ensureCurrent()) return;
		const current = claimPlay();
		void import('./radio.js').then((radio) => {
			if (current() && owner.isCurrent()) void radio.startRadio(player, radio.trackSeeds(songs), name, current);
		});
	}
});

export const songRadio = (player: AppPlayer) => (row: Owned<TrackRow>) => {
	const owner = ownerOfItem(row);
	if (!owner || !owner.ensureCurrent()) return;
	const [mbid] = recordingIds([row]);
	if (!mbid) return;
	const seed = deriveOwned(row, { kind: 'track' as const, mbid });
	const current = claimPlay();
	void import('./radio.js').then((radio) => {
		if (current() && owner.isCurrent()) void radio.startRadio(player, [seed], row.title, current);
	});
};
