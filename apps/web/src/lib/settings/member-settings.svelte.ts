import { PUBLIC_API_BASE_URL } from '$app/env/public';
import { ApiClient, ApiError, bindPress, DEFAULT_MEMBER_SETTINGS, type MemberSettings } from '../api/client.js';
import { observeAccountSession } from '../auth-fence.js';

function createMemberSettings() {
	let value = $state.raw<MemberSettings>(DEFAULT_MEMBER_SETTINGS);
	let catalogueVersion = $state(0);
	let loaded = $state(false);
	let confirmed = DEFAULT_MEMBER_SETTINGS;
	let pending: Promise<void> | undefined;
	let epoch = 0;
	let saves: Promise<unknown> = Promise.resolve();

	const publish = (next: MemberSettings) => {
		if (next.show_unavailable !== value.show_unavailable) catalogueVersion++;
		value = next;
	};
	const account = observeAccountSession(() => {
		epoch++;
		saves = Promise.resolve();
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
		get catalogueVersion() {
			return catalogueVersion;
		},
		get loaded() {
			return loaded;
		},
		load,
		async update(patch: Partial<MemberSettings>) {
			const presser = bindPress(account);
			const run = epoch;
			publish({ ...value, ...patch });
			const save = saves.then(async () => {
				if (run !== epoch) throw new Error('Account changed');
				await presser.send((api) => api.putMemberSettings(patch));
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
