export type SnapshotStorage = Pick<Storage, 'getItem' | 'setItem' | 'removeItem'>;
export type StorageKind = 'session' | 'local';
export type GetStorage = () => Pick<Storage, 'getItem' | 'setItem'> | null;

export function browserStorage(kind: StorageKind): SnapshotStorage | null {
	try {
		return kind === 'session' ? window.sessionStorage : window.localStorage;
	} catch {
		return null;
	}
}

type Read<T> = { kind: 'value'; value: T } | { kind: 'missing' } | { kind: 'unreadable' };

export function setting<T>(
	key: string,
	decode: (value: unknown) => T | undefined,
	encode: (value: T) => string = JSON.stringify,
	getStorage: GetStorage = () => browserStorage('local')
) {
	function read(): Read<T> & ({ kind: 'unreadable' } | { save: (value: T) => void }) {
		try {
			const storage = getStorage();
			if (!storage) return { kind: 'unreadable' };
			const raw = storage.getItem(key);
			const save = (next: T) => {
				try { storage.setItem(key, encode(next)); } catch {}
			};
			if (raw === null) return { kind: 'missing', save };
			const value = decode(JSON.parse(raw));
			return value === undefined ? { kind: 'unreadable' } : { kind: 'value', value, save };
		} catch {
			return { kind: 'unreadable' };
		}
	}

	return {
		read: (): Read<T> => read(),
		/** Puts a value over whatever is stored, readable or not. Only for a listener who starts over. */
		replace(value: T): T {
			try { getStorage()?.setItem(key, encode(value)); } catch {}
			return value;
		},
		update(fallback: T, change: (base: T) => T): T {
			const saved = read();
			const next = change(saved.kind === 'value' ? saved.value : fallback);
			if (saved.kind !== 'unreadable') saved.save(next);
			return next;
		}
	};
}
