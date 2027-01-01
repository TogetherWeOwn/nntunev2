import { ApiError, isOtherSignIn, needsReload, ownChoices, reloadAfterSwitch, type TasteKind } from '../api/client.js';
import { observeAccountSession, type AccountSession } from '../auth-fence.js';
import { pushToast } from '../shell/toasts.js';

const keyOf = (kind: TasteKind, id: string) => `${kind}:${id}`;

function createTasteExclusions() {
	let excluded = $state.raw<ReadonlySet<string>>(new Set());
	let loaded = $state(false);
	let pending: Promise<void> | undefined;
	let wanted = false;
	let epoch = 0;
	let saves: Promise<unknown> = Promise.resolve();

	const forget = () => {
		epoch++;
		saves = Promise.resolve();
		pending = undefined;
		loaded = false;
		excluded = new Set();
		if (wanted) reload.start();
	};
	const account = observeAccountSession(forget);
	const own = ownChoices(account, () => {
		wanted = true;
		forget();
	});
	const reload = reloadAfterSwitch(() => load());

	const write = (key: string, on: boolean) => {
		const next = new Set(excluded);
		if (on) next.add(key);
		else next.delete(key);
		excluded = next;
	};

	function load() {
		wanted = true;
		account.prepare();
		return (pending ??= (async () => {
			const run = epoch;
			try {
				const { items } = await own.read((api) => api.getTasteExclusions());
				if (run === epoch) {
					excluded = new Set(items.map(({ kind, target_id }) => keyOf(kind, target_id)));
					loaded = true;
					reload.done();
				}
			} catch (cause) {
				if (run !== epoch) return;
				if (!(cause instanceof ApiError && cause.status === 401)) pending = undefined;
				reload.failed(cause);
			}
		})());
	}

	return {
		get loaded() {
			return loaded;
		},
		load,
		has: (kind: TasteKind, id: string) => excluded.has(keyOf(kind, id)),
		async set(kind: TasteKind, id: string, on: boolean, asker?: AccountSession) {
			const presser = own.press(asker);
			const run = epoch;
			const key = keyOf(kind, id);
			write(key, on);
			const save = saves.then(async () => {
				if (run !== epoch) throw new Error('Account changed');
				await presser.send((api, named) => api.setTasteExclusion(kind, id, on, named));
			});
			saves = save.catch(() => {});
			try {
				await save;
				if (presser.isCurrent()) pushToast(on ? 'Excluded from your taste profile.' : 'Included in your taste profile.');
				return true;
			} catch (cause) {
				if (run === epoch && excluded.has(key) === on) write(key, !on);
				if (isOtherSignIn(cause) || await presser.tells()) pushToast(`We couldn’t update your taste profile. ${needsReload(cause) ? 'Reload this page and try' : 'Try'} again.`);
				return false;
			}
		}
	};
}

export const tasteExclusions = createTasteExclusions();
