import { expect, test, vi } from 'vitest';
import { setting } from './storage.js';

test('only an absent key can be initialized, and a present zero or empty text survives an edit', () => {
	let raw: string | null = null;
	const storage = {
		getItem: () => raw,
		setItem: vi.fn((_: string, value: string) => { raw = value; })
	};
	const field = setting('field', (v) => typeof v === 'string' || typeof v === 'number' ? v : undefined,
		JSON.stringify, () => storage);
	expect(field.read().kind).toBe('missing');
	field.update(1, () => 0);
	expect(field.update(1, (v) => v)).toBe(0);
	field.update('label', () => '');
	expect(field.update('label', (v) => v)).toBe('');
	expect(raw).toBe('""');

	for (raw of ['{', 'null', 'false']) {
		storage.setItem.mockClear();
		expect(field.read().kind).toBe('unreadable');
		field.update('label', () => 'edited');
		expect(storage.setItem).not.toHaveBeenCalled();
	}
});
