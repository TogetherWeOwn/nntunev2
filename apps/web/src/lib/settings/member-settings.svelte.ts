import { ApiError, DEFAULT_MEMBER_SETTINGS, type MemberSettings } from '../api/client.js';
import { defineListenerStore, listener, type ListenerOwner } from '../listener/index.svelte.js';

interface MemberSettingsStore {
	readonly value: MemberSettings;
	readonly catalogueVersion: number;
	readonly loaded: boolean;
	load(): Promise<void>;
	update(patch: Partial<MemberSettings>): Promise<void>;
}

function createOwnerMemberSettings(owner: ListenerOwner): MemberSettingsStore {
	let value = $state.raw<MemberSettings>(DEFAULT_MEMBER_SETTINGS);
	let catalogueVersion = $state(0);
	let loaded = $state(false);
	let confirmed = DEFAULT_MEMBER_SETTINGS;
	let pending: Promise<void> | undefined;
	let saves: Promise<unknown> = Promise.resolve();

	const publish = (next: MemberSettings) => {
		if (next.show_unavailable !== value.show_unavailable) catalogueVersion++;
		value = next;
	};

	function load() {
		if (!owner.isCurrent()) return Promise.resolve();
		return (pending ??= (async () => {
			try {
				const settings = await owner.api.getMemberSettings(owner.signal);
				if (owner.isCurrent()) {
					loaded = true;
					confirmed = settings;
					publish(settings);
				}
			} catch (cause) {
				if (owner.isCurrent() && !(cause instanceof ApiError && cause.status === 401)) pending = undefined;
			}
		})());
	}

	return {
		get value() { return value; },
		get catalogueVersion() { return catalogueVersion; },
		get loaded() { return loaded; },
		load,
		async update(patch: Partial<MemberSettings>) {
			if (!owner.isCurrent()) throw new Error('Account changed');
			publish({ ...value, ...patch });
			const save = saves.then(async () => {
				if (!owner.isCurrent()) throw new Error('Account changed');
				await owner.api.putMemberSettings(patch);
				if (owner.isCurrent()) confirmed = { ...confirmed, ...patch };
			});
			saves = save.catch(() => {});
			try {
				await save;
			} catch (cause) {
				if (owner.isCurrent()) {
					const undone = Object.fromEntries(
						Object.entries(patch)
							.filter(([key, wanted]) => value[key as keyof MemberSettings] === wanted)
							.map(([key]) => [key, confirmed[key as keyof MemberSettings]])
					);
					publish({ ...value, ...undone });
				}
				throw cause;
			}
		}
	};
}

const emptySettings = (): MemberSettingsStore => ({
	value: DEFAULT_MEMBER_SETTINGS,
	catalogueVersion: 0,
	loaded: false,
	load: async () => {},
	update: async () => { throw new Error('No account session'); }
});

const settingsStore = defineListenerStore(createOwnerMemberSettings, emptySettings);
const currentCatalogueVersion = $derived(settingsStore.current.catalogueVersion);

export const settingsFor = (owner: ListenerOwner): MemberSettingsStore => settingsStore.forOwner(owner);

export const memberSettings: MemberSettingsStore = {
	get value() { return settingsStore.current.value; },
	get catalogueVersion() { return currentCatalogueVersion; },
	get loaded() { return settingsStore.current.loaded; },
	async load() {
		const owner = listener.current?.isCurrent() ? listener.current : await listener.acquire();
		if (owner) await settingsStore.forOwner(owner).load();
	},
	async update(patch: Partial<MemberSettings>) {
		const owner = listener.current?.isCurrent() ? listener.current : await listener.acquire();
		if (!owner) throw new Error('No account session');
		return settingsStore.forOwner(owner).update(patch);
	}
};
