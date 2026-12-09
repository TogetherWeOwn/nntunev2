import { PUBLIC_API_BASE_URL } from '$app/env/public';
import { ApiClient, ApiError, DEFAULT_MEMBER_SETTINGS, type MemberSettings } from '../api/client.js';
import { observeAccountSession } from '../auth-fence.js';

/** The signed-in member's saved settings, read once per account. Signed-out visitors keep the defaults. */
function createMemberSettings() {
	let value = $state.raw<MemberSettings>(DEFAULT_MEMBER_SETTINGS);
	let catalogueVersion = $state(0);
	let loaded = $state(false);
	// The last values the server confirmed, which a failed save goes back to.
	let confirmed = DEFAULT_MEMBER_SETTINGS;
	let pending: Promise<void> | undefined;
	let epoch = 0;
	// Saves run one after another so the last click is the value the server keeps.
	let saves: Promise<unknown> = Promise.resolve();

	const publish = (next: MemberSettings) => {
		if (next.show_unavailable !== value.show_unavailable) catalogueVersion++;
		value = next;
	};
	// A new account must not inherit the previous member's choices.
	const account = observeAccountSession(() => {
		epoch++;
		pending = undefined;
		loaded = false;
		confirmed = DEFAULT_MEMBER_SETTINGS;
		publish(DEFAULT_MEMBER_SETTINGS);
	});

	async function client() {
		account.prepare();
		const owner = await account.capture();
		if (!owner) throw new Error('No account session');
		return new ApiClient({ baseUrl: PUBLIC_API_BASE_URL, session: { owner } });
	}

	// A failed read keeps the defaults. Only a 401 is remembered; any other failure is tried again on the next call.
	function load() {
		account.prepare();
		return (pending ??= (async () => {
			const run = epoch;
			try {
				const settings = await (await client()).getMemberSettings();
				if (run === epoch) {
					loaded = true;
					confirmed = settings;
					publish(settings);
				}
			} catch (cause) {
				if (run === epoch && !(cause instanceof ApiError && cause.status === 401)) pending = undefined;
			}
		})());
	}

	return {
		get value() {
			return value;
		},
		/** Changes whenever "Show songs we don't have yet" does, so a catalogue page can depend on it. */
		get catalogueVersion() {
			return catalogueVersion;
		},
		/** True once the saved settings were read for the current account. */
		get loaded() {
			return loaded;
		},
		load,
		/** Applies the change at once and saves it. When saving fails, the changed fields go back and the error is thrown. */
		async update(patch: Partial<MemberSettings>) {
			const run = epoch;
			publish({ ...value, ...patch });
			const save = saves.then(async () => {
				if (run !== epoch) throw new Error('Account changed');
				await (await client()).putMemberSettings(patch);
				if (run === epoch) confirmed = { ...confirmed, ...patch };
			});
			saves = save.catch(() => {});
			try {
				await save;
			} catch (cause) {
				if (run === epoch) {
					const undone = Object.fromEntries(
						Object.entries(patch).filter(([key, wanted]) => value[key as keyof MemberSettings] === wanted)
							.map(([key]) => [key, confirmed[key as keyof MemberSettings]])
					);
					publish({ ...value, ...undone });
				}
				throw cause;
			}
		}
	};
}

export const memberSettings = createMemberSettings();
