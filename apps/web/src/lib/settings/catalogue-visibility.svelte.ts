import { PUBLIC_API_BASE_URL } from '$app/env/public';
import { ApiClient, ApiError } from '../api/client.js';
import { observeAccountSession } from '../auth-fence.js';

/** The member's "Show songs we don't have yet" choice. Pages wait on `playableOnly()` before their
 * first catalogue read and re-read when `version` changes. */
function createCatalogueVisibility() {
	let showUnavailable = $state(true);
	let version = $state(0);
	let loaded = $state(false);
	// The last value the server confirmed, which a failed save goes back to.
	let confirmed = true;
	let pending: Promise<void> | undefined;
	let epoch = 0;
	// Saves run one after another so the last click is the value the server keeps.
	let saves: Promise<unknown> = Promise.resolve();

	const publish = (value: boolean) => {
		if (value === showUnavailable) return;
		showUnavailable = value;
		version++;
	};
	// A new account must not inherit the previous member's choice.
	const account = observeAccountSession(() => {
		epoch++;
		pending = undefined;
		loaded = false;
		confirmed = true;
		publish(true);
	});

	async function client() {
		account.prepare();
		const owner = await account.capture();
		if (!owner) throw new Error('No account session');
		return new ApiClient({ baseUrl: PUBLIC_API_BASE_URL, session: { owner } });
	}

	// A failed read falls back to showing everything, today's behaviour. Only a 401 is remembered;
	// any other failure is tried again on the next call.
	function load() {
		account.prepare();
		return (pending ??= (async () => {
			const run = epoch;
			try {
				const value = await (await client()).getMemberSettings();
				if (run === epoch) {
					loaded = true;
					confirmed = value;
					publish(value);
				}
			} catch (cause) {
				if (run === epoch && !(cause instanceof ApiError && cause.status === 401)) pending = undefined;
			}
		})());
	}

	return {
		get showUnavailable() {
			return showUnavailable;
		},
		/** Changes whenever the choice does, so a page can depend on it. */
		get version() {
			return version;
		},
		/** True once the saved choice was read for the current account. */
		get loaded() {
			return loaded;
		},
		/** Resolves once the saved choice is known: true when catalogue reads should send `playable=1`. */
		playableOnly: () => load().then(() => !showUnavailable),
		/** Applies the choice at once, saves it, and puts it back if saving fails. */
		async set(next: boolean) {
			if (next === showUnavailable) return true;
			const run = epoch;
			publish(next);
			const save = saves.then(async () => {
				if (run !== epoch) throw new Error('Account changed');
				await (await client()).putMemberSettings(next);
				if (run === epoch) confirmed = next;
			});
			saves = save.catch(() => {});
			try {
				await save;
				return true;
			} catch {
				if (run === epoch && showUnavailable === next) publish(confirmed);
				return false;
			}
		}
	};
}

export const catalogueVisibility = createCatalogueVisibility();
