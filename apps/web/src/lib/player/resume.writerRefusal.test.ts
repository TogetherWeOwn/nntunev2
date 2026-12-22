import { describe, expect, it } from 'vitest';
import { MAX_RESUME_ENTRIES, MAX_SERIALIZED_CHARS } from './localStateBounds.js';
import { createResumeStore, RESUME_STORAGE_KEY } from './resume.js';

function fakeStorage(initial: Record<string, string> = {}) {
	const map = new Map(Object.entries(initial));
	return {
		getItem: (key: string) => map.get(key) ?? null,
		setItem: (key: string, value: string) => void map.set(key, value),
		removeItem: (key: string) => void map.delete(key)
	};
}

function nearCapRaw(): { raw: string; firstId: string } {
	const ids: string[] = [];
	for (let i = 0; i < MAX_RESUME_ENTRIES; i += 1) {
		ids.push(`${String(i).padStart(3, '0')}${'x'.repeat(242)}`);
	}
	const raw = `{${ids.map((id) => `${JSON.stringify(id)}:1e20`).join(',')}}`;
	return { raw, firstId: ids[0] };
}

describe('resume clear() writer refusal', () => {
	it('preserves prior bytes when clearing would rewrite over the cap', () => {
		const { raw, firstId } = nearCapRaw();
		expect(raw.length).toBeLessThanOrEqual(MAX_SERIALIZED_CHARS);

		const storage = fakeStorage({ [RESUME_STORAGE_KEY]: raw });
		const resume = createResumeStore({ storage });
		expect(resume.positionFor(firstId)).toBe(1e20);

		resume.clear(firstId);

		expect(storage.getItem(RESUME_STORAGE_KEY)).toBe(raw);
		expect(resume.positionFor('001' + 'x'.repeat(242))).toBe(1e20);
	});
});
