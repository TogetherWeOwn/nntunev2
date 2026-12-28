import { setting, type GetStorage } from '../settings/storage.js';

export interface SoundPreference {
	volume: number;
	muted: boolean;
}

export const SOUND_PREFERENCE_STORAGE_KEY = 'nntune:sound-preference:v1';

function defaults(): SoundPreference {
	return { volume: 1, muted: false };
}

function validSound(value: unknown): value is SoundPreference {
	if (typeof value !== 'object' || !value) return false;
	const sound = value as Partial<SoundPreference>;
	return typeof sound.volume === 'number' && sound.volume >= 0 &&
		sound.volume <= 1 && typeof sound.muted === 'boolean';
}

function decodeSound(value: unknown): SoundPreference | undefined {
	if (validSound(value) && 'version' in value && value.version === 1) {
		return { volume: value.volume, muted: value.muted };
	}
}

export function serializeSoundPreference(value: SoundPreference): string {
	const sound = validSound(value) ? value : defaults();
	return JSON.stringify({ version: 1, volume: sound.volume, muted: sound.muted });
}

export function soundPreference(getStorage?: GetStorage) {
	const sound = setting(SOUND_PREFERENCE_STORAGE_KEY, decodeSound, serializeSoundPreference, getStorage);
	return {
		load() {
			const saved = sound.read();
			return saved.kind === 'value' ? saved.value : defaults();
		},
		update(before: SoundPreference, after: SoundPreference & { restricted?: boolean }, local = before) {
			const volumeChanged = !after.restricted && before.volume !== after.volume;
			const muteChanged = before.muted !== after.muted;
			if (!volumeChanged && !muteChanged) return local;
			const change = (base: SoundPreference) => ({
				volume: volumeChanged ? after.volume : base.volume,
				muted: muteChanged ? after.muted : base.muted
			});
			sound.update(local, change);
			return change(local);
		}
	};
}

/** Read back actual values: some platforms throw or silently ignore volume writes. */
export function applySoundPreference(
	element: Pick<HTMLMediaElement, 'volume' | 'muted'>,
	preference: SoundPreference
): SoundPreference & { restricted: boolean } {
	try {
		if (element.volume !== preference.volume) element.volume = preference.volume;
	} catch {}
	try {
		if (element.muted !== preference.muted) element.muted = preference.muted;
	} catch {
		// Reflect actual mute even on a platform that rejects this setter too.
	}
	return {
		volume: element.volume,
		muted: element.muted,
		restricted: element.volume !== preference.volume
	};
}
