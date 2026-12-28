import { afterEach, expect, it, vi } from 'vitest';
import { setup } from './fixtures/browserPlayback.js';
import { SOUND_PREFERENCE_STORAGE_KEY } from './soundPreference.js';

afterEach(() => { vi.unstubAllGlobals(); });

async function openPlayer() {
	const { player, play } = setup();
	await play(0);
	expect(player.media.audio?.paused).toBe(false);
	return player;
}

async function volumeAfterReload(recover: 'before mute' | 'after mute') {
	const items = new Map<string, string>();
	let blocked = false;
	vi.stubGlobal('window', {
		localStorage: {
			getItem(key: string) {
				if (blocked && key === SOUND_PREFERENCE_STORAGE_KEY) {
					throw new DOMException('Storage blocked', 'SecurityError');
				}
				return items.get(key) ?? null;
			},
			setItem(key: string, value: string) { items.set(key, value); }
		}
	});

	const first = await openPlayer();
	expect(first.media.sound.setVolume(0)).toBe(0);
	first.destroy();

	blocked = true;
	const player = await openPlayer();
	expect(player.media.audio?.volume).toBe(1);
	blocked = recover === 'after mute';
	player.media.sound.toggleMute();
	expect(player.media.audio?.muted).toBe(true);
	blocked = false;
	player.media.sound.toggleMute();
	expect(player.media.audio?.muted).toBe(false);
	player.destroy();

	const reloaded = await openPlayer();
	expect(reloaded.media.audio?.muted).toBe(false);
	return reloaded.media.audio?.volume;
}

it('keeps zero volume on reload when storage reads recover before mute', async () => {
	expect(await volumeAfterReload('before mute')).toBe(0);
});

it('muting during a storage read failure and unmuting after recovery keeps zero volume on reload', async () => {
	expect(await volumeAfterReload('after mute')).toBe(0);
});
