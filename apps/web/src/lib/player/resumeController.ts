import { MAX_OPAQUE_ID_CHARS } from './localStateBounds.js';
import { createResumeStore, type ResumeStoreDeps } from './resume.js';

type PositionObservation = 'sample' | 'flush' | 'seeked' | 'ended';

type PositionAttachment = {
	trackId: string;
	audio: HTMLAudioElement;
	source: string;
	ownsAttachment: () => boolean;
	storage: () => ResumeStoreDeps['storage'] | null;
};

export function createResumeController() {
	let scope: string | null = null;
	let current: object | undefined;

	return {
		setScope(value: string | null): void {
			const next = value?.length === 64 && /^[a-f0-9]+$/.test(value) ? value : null;
			if (next !== scope) current = undefined;
			scope = next;
		},
		attach({ trackId, audio, source, ownsAttachment, storage: getStorage }: PositionAttachment) {
			current = undefined;
			if (!scope || !source || !trackId || trackId.length > MAX_OPAQUE_ID_CHARS) return;
			const receipt = {};
			current = receipt;
			const storageKey = `nntune:library-position:v1:${scope}`;

			function matches(): boolean {
				const owns = () => current === receipt && ownsAttachment() && current === receipt;
				if (!owns() || !audio.isConnected || audio.getAttribute('src') !== source) return false;
				// Match the selected resource as well as the attribute. A decoder can
				// still report the previous resource during a src transition.
				const selected = audio.currentSrc;
				return selected !== '' && selected === audio.src && owns();
			}

			let observing = false;
			let lastPosition: number | undefined;
			let completion: { status: 'pending' | 'cleared'; seconds: number } | undefined;
			function observe(kind: PositionObservation): void {
				if (observing) return;
				observing = true;
				try {
					if (!matches() || audio.error !== null || audio.seeking) return;
					const ended = audio.ended;
					const clearing = ended && (kind === 'ended' || (kind === 'flush' && completion?.status === 'pending'));
					if (clearing) {
						if (completion?.status === 'cleared') return;
					} else if (ended || kind === 'ended' || (kind === 'flush' && completion)) {
						return;
					}
					const seconds = audio.currentTime;
					if (!clearing) {
						if (seconds === completion?.seconds) return;
						if (!Number.isFinite(seconds) || seconds < 0 || seconds === lastPosition) return;
						if (seconds === 0 && lastPosition === undefined && (kind !== 'seeked' || completion)) return;
						if (kind === 'sample' && Math.abs(seconds - (lastPosition ?? 0)) < 5) return;
					}
					if (!matches()) return;
					if (clearing) {
						lastPosition = undefined;
						completion ??= { status: 'pending', seconds };
					}
					const storage = getStorage();
					if (!storage || !matches()) return;
					let read = false;
					let writeRequested = false;
					let saved = false;
					const store = createResumeStore({ storageKey, storage: {
						getItem(key) {
							const get = storage.getItem;
							if (!matches()) return null;
							const raw = get.call(storage, key);
							read = matches();
							return read ? raw : null;
						},
						setItem(key, value) {
							writeRequested = true;
							const set = storage.setItem;
							if (!read || !matches()) return;
							set.call(storage, key, value);
							saved = true;
						},
						removeItem(key) {
							const remove = storage.removeItem;
							if (read && matches()) remove.call(storage, key);
						}
					} });
					if (clearing) {
						store.clear(trackId);
						if (completion && read && (!writeRequested || saved)) completion.status = 'cleared';
					} else {
						store.save(trackId, seconds);
						if (saved) {
							lastPosition = seconds;
							completion = undefined;
						}
					}
				} catch {} finally {
					observing = false;
				}
			}

			return {
				observe,
				detach() {
					observe('flush');
					if (current === receipt) current = undefined;
				}
			};
		}
	};
}
