import { describe, expect, it } from 'vitest';

interface RangeSelectionModule {
	selectRange: (
		selection: readonly string[],
		displayedIds: readonly string[],
		anchorId: string | null,
		focusId: unknown
	) => string[];
}

function isRangeSelectionModule(value: unknown): value is RangeSelectionModule {
	if (value === null || typeof value !== 'object') return false;
	const candidate = value as Record<string, unknown>;
	return typeof candidate['selectRange'] === 'function';
}

const MODULE_SPECIFIER: string = './selection.js';

async function loadModule(): Promise<RangeSelectionModule | null> {
	try {
		const loaded: unknown = await import(MODULE_SPECIFIER);
		return isRangeSelectionModule(loaded) ? loaded : null;
	} catch {
		return null;
	}
}

async function requireModule(caseId: string): Promise<RangeSelectionModule> {
	const mod = await loadModule();
	expect(
		mod,
		`${caseId}: selection.ts ships selectRange under the locked contract (see this file's header)`
	).not.toBeNull();
	if (mod === null) throw new Error(`${caseId}: selectRange export missing`);
	return mod;
}

const DISPLAYED: readonly string[] = [
	'row-zulu',
	'row-alpha',
	'row-mike',
	'row-bravo',
	'row-kilo',
	'row-delta'
];

describe('contiguous range application', () => {

	it('RNG-U-02 a backward range appends displayed-ascending, not anchor-first', async () => {
		const mod = await requireModule('RNG-U-02');

		expect(mod.selectRange(['row-kilo'], DISPLAYED, 'row-kilo', 'row-alpha')).toEqual([
			'row-kilo',
			'row-alpha',
			'row-mike',
			'row-bravo'
		]);
	});

	it('RNG-U-03 Shift on the selected anchor row is a no-op, never a toggle-off', async () => {
		const mod = await requireModule('RNG-U-03');

		const selection = ['row-mike'];
		expect(mod.selectRange(selection, DISPLAYED, 'row-mike', 'row-mike')).toBe(selection);
	});

	it('RNG-U-13 already-selected middles are skipped and survivors keep activation order', async () => {
		const mod = await requireModule('RNG-U-13');

		expect(
			mod.selectRange(['row-bravo', 'row-zulu'], DISPLAYED, 'row-zulu', 'row-kilo')
		).toEqual(['row-bravo', 'row-zulu', 'row-alpha', 'row-mike', 'row-kilo']);
	});
});

describe('anchor reset falls back to a plain toggle', () => {

	it('RNG-U-08 an anchor absent from the displayed list toggles the focus', async () => {
		const mod = await requireModule('RNG-U-08');

		expect(
			mod.selectRange(['row-alpha'], ['row-alpha', 'row-mike'], 'row-gone', 'row-mike')
		).toEqual(['row-alpha', 'row-mike']);
	});
});

describe('hidden rows are never touched', () => {
	it('RNG-U-09 a focus absent from the displayed list is a no-op', async () => {
		const mod = await requireModule('RNG-U-09');

		const selection = ['row-alpha'];
		expect(
			mod.selectRange(selection, ['row-alpha', 'row-mike'], 'row-alpha', 'row-gone')
		).toBe(selection);
	});

	it('RNG-U-12 duplicate displayed IDs resolve spans by first occurrence', async () => {
		const mod = await requireModule('RNG-U-12');

		const displayed = ['row-alpha', 'row-mike', 'row-alpha', 'row-bravo'];
		expect(mod.selectRange([], displayed, 'row-alpha', 'row-bravo')).toEqual([
			'row-alpha',
			'row-mike',
			'row-bravo'
		]);
	});
});

describe('range purity', () => {
	it('RNG-U-15 range application never mutates its inputs', async () => {
		const mod = await requireModule('RNG-U-15');

		const selection = ['row-bravo', 'row-zulu'];
		const displayed = [...DISPLAYED];
		const beforeSelection = JSON.stringify(selection);
		const beforeDisplayed = JSON.stringify(displayed);

		const ranged = mod.selectRange(selection, displayed, 'row-zulu', 'row-kilo');

		expect(JSON.stringify(selection)).toBe(beforeSelection);
		expect(JSON.stringify(displayed)).toBe(beforeDisplayed);
		expect(ranged).not.toBe(selection);
		expect(ranged).toEqual(['row-bravo', 'row-zulu', 'row-alpha', 'row-mike', 'row-kilo']);
	});
});
