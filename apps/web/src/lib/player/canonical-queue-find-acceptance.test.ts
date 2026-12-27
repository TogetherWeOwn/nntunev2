import { describe, expect, it } from 'vitest';
import { appendSelection } from '../library/selection.js';
import { createQueue } from './queue.js';

const E_ACUTE = 'é';
const E_DECOMPOSED = 'é';
const E_ACUTE_UPPER = 'É';
const A_RING = 'Å';
const A_RING_DECOMPOSED = 'Å';
const A_CIRCUMFLEX_ACUTE = 'ấ';
const A_CIRCUMFLEX_ACUTE_DECOMPOSED = 'ấ';
const HANGUL_GA = '가';
const HANGUL_GA_DECOMPOSED = '가';
const LIGATURE_FI = 'ﬁ';
const CIRCLED_ONE = '①';
const FULLWIDTH_A = 'Ａ';
const ROMAN_EIGHT = 'Ⅷ';

type MatchTrack = { id: string; title: string; artist?: string | null };
type Matcher = (track: MatchTrack, query: string) => boolean;

async function loadMatcher(): Promise<Matcher | undefined> {
	try {
		const created = await import('./queueFilter.js');
		const fn = (created as Record<string, unknown>)['matchesQueueQuery'];
		if (typeof fn === 'function') return fn as Matcher;
	} catch {}
	return undefined;
}

const MISSING =
	'missing behavior: extend matchesQueueQuery(track, query) in ' +
	'apps/web/src/lib/player/queueFilter.ts with NFC canonical equivalence ' +
	'on title/artist comparison (ids stay byte-literal) — contract header of ' +
	'apps/web/src/lib/player/canonical-queue-find-acceptance.test.ts';

async function requireMatcher(): Promise<Matcher> {
	const fn = await loadMatcher();
	expect(fn, MISSING).toBeDefined();
	return fn as Matcher;
}

const points = (value: string): (number | undefined)[] =>
	[...value].map((character) => character.codePointAt(0));

function receipt(case_id: string, expected: unknown, actual: unknown, status: 'PASS' | 'FAIL') {
	console.log(
		JSON.stringify({
			case_id,
			expected,
			actual,
			status,
			error_code: status === 'PASS' ? null : 'CANONICAL_QUEUE_FIND_CONTRACT',
			next_action:
				status === 'PASS'
					? 'none'
					: 'Apply NFC canonical equivalence to the shared queue title/artist matching; keep ids byte-literal.'
		})
	);
}

async function check(case_id: string, expected: unknown, run: () => unknown) {
	let actual: unknown = { error: 'case did not run' };
	let ran = false;
	try {
		actual = run();
		ran = true;
		expect(actual).toEqual(expected);
		receipt(case_id, expected, actual, 'PASS');
	} catch (error) {
		if (!ran) actual = { error: error instanceof Error ? error.message : String(error) };
		receipt(case_id, expected, actual, 'FAIL');
		throw error;
	}
}

describe('canonical queue find: fixture guard and baseline controls (pass before and after)', () => {
	it('[CF-QC00] fixture constants hold their intended code points and NFC relations', () => {
		expect(points(E_ACUTE)).toEqual([0xe9]);
		expect(points(E_DECOMPOSED)).toEqual([0x65, 0x301]);
		expect(points(E_ACUTE_UPPER)).toEqual([0xc9]);
		expect(points(A_RING)).toEqual([0xc5]);
		expect(points(A_RING_DECOMPOSED)).toEqual([0x41, 0x30a]);
		expect(points(A_CIRCUMFLEX_ACUTE)).toEqual([0x1ea5]);
		expect(points(A_CIRCUMFLEX_ACUTE_DECOMPOSED)).toEqual([0x61, 0x302, 0x301]);
		expect(points(HANGUL_GA)).toEqual([0xac00]);
		expect(points(HANGUL_GA_DECOMPOSED)).toEqual([0x1100, 0x1161]);
		expect(points(LIGATURE_FI)).toEqual([0xfb01]);
		expect(points(CIRCLED_ONE)).toEqual([0x2460]);
		expect(points(FULLWIDTH_A)).toEqual([0xff21]);
		expect(points(ROMAN_EIGHT)).toEqual([0x2167]);
		expect(E_DECOMPOSED.normalize('NFC')).toBe(E_ACUTE);
		expect(A_RING_DECOMPOSED.normalize('NFC')).toBe(A_RING);
		expect(A_CIRCUMFLEX_ACUTE_DECOMPOSED.normalize('NFC')).toBe(A_CIRCUMFLEX_ACUTE);
		expect(HANGUL_GA_DECOMPOSED.normalize('NFC')).toBe(HANGUL_GA);
		for (const stable of [E_ACUTE, LIGATURE_FI, CIRCLED_ONE, FULLWIDTH_A, ROMAN_EIGHT]) {
			expect(stable.normalize('NFC')).toBe(stable);
		}
		receipt('[CF-QC00]', 'fixture byte shapes intact', 'fixture byte shapes intact', 'PASS');
	});
});

describe('canonical queue find: pure matching over queued tracks', () => {
	it('[CF-Q01] a composed title matches a decomposed query and vice versa', async () => {
		const matches = await requireMatcher();
		const composed = { id: 'cf-q-title-composed', title: `${E_ACUTE}clair`, artist: 'North' };
		const decomposed = { id: 'cf-q-title-decomposed', title: `${E_DECOMPOSED}clair`, artist: 'North' };
		await check('[CF-Q01a]', true, () => matches(composed, `${E_DECOMPOSED}clair`));
		await check('[CF-Q01b]', true, () => matches(decomposed, `${E_ACUTE}clair`));
		await check('[CF-Q01c]', true, () => matches(decomposed, ` ${E_ACUTE_UPPER}CLAIR `));
		await check('[CF-Q01d]', false, () => matches(composed, 'unrelated tune'));
	});

	it('[CF-Q04] accents stay significant: bare e never matches accented vowels', async () => {
		const matches = await requireMatcher();
		const accented = { id: 'cf-q-accented', title: `${E_ACUTE}clair`, artist: `${E_ACUTE}cho` };
		const bare = { id: 'cf-q-bare', title: 'Eclair', artist: 'Echo' };
		await check('[CF-Q04a]', false, () => matches(accented, 'eclair'));
		await check('[CF-Q04b]', true, () => matches(bare, 'ECLAIR'));
		await check('[CF-Q04c]', true, () => matches(accented, `${E_ACUTE}clair`));
		await check('[CF-Q04d]', false, () => matches(accented, 'echo'));
	});

	it('[CF-Q05] compatibility-only lookalikes never match', async () => {
		const matches = await requireMatcher();
		const fi = { id: 'cf-q-fi', title: `${LIGATURE_FI}nishing Song`, artist: 'North' };
		const circled = { id: 'cf-q-circled', title: `Take ${CIRCLED_ONE}`, artist: 'North' };
		const fullwidth = { id: 'cf-q-fullwidth', title: `${FULLWIDTH_A}pple Song`, artist: 'North' };
		const roman = { id: 'cf-q-roman', title: `Part ${ROMAN_EIGHT}`, artist: 'North' };
		const ascii = { id: 'cf-q-ascii', title: 'Finishing Take Apple Part', artist: 'North' };
		await check('[CF-Q05a]', false, () => matches(fi, 'finishing'));
		await check('[CF-Q05b]', true, () => matches(ascii, 'finishing'));
		await check('[CF-Q05c]', true, () => matches(fi, `${LIGATURE_FI}nishing`));
		await check('[CF-Q05d]', false, () => matches(circled, 'take 1'));
		await check('[CF-Q05e]', true, () => matches(circled, `take ${CIRCLED_ONE}`));
		await check('[CF-Q05f]', false, () => matches(fullwidth, 'apple'));
		await check('[CF-Q05g]', true, () => matches(fullwidth, `${FULLWIDTH_A}pple`));
		await check('[CF-Q05h]', false, () => matches(roman, 'part viii'));
		await check('[CF-Q05i]', true, () => matches(roman, `part ${ROMAN_EIGHT}`));
	});

	it('[CF-Q06] a blank title rendering as an id stays byte-literal in both directions', async () => {
		const matches = await requireMatcher();
		const decomposedId = { id: `canon-${E_DECOMPOSED}-id`, title: '   ' };
		const composedId = { id: `canon-${E_ACUTE}-id`, title: '' };
		await check('[CF-Q06a]', false, () => matches(decomposedId, `canon-${E_ACUTE}-id`));
		await check('[CF-Q06b]', false, () => matches(composedId, `canon-${E_DECOMPOSED}-id`));
		await check('[CF-Q06c]', true, () => matches(decomposedId, ` CANON-${E_DECOMPOSED}-ID `));
		await check('[CF-Q06d]', true, () => matches(composedId, `canon-${E_ACUTE}-id`));
		await check('[CF-Q06e]', true, () =>
			matches({ id: 'empty-title-id', title: '' }, 'TITLE-ID')
		);

		const ids = [composedId.id, decomposedId.id];
		const { queue } = appendSelection(createQueue([]), ids, [composedId, decomposedId]);
		for (const query of ids) {
			const hits = queue.tracks.filter((track) => matches(track, query));
			expect(hits.map((track) => track.id)).toEqual([query]);
		}
	});
});

function enqueueLibraryItem(id: string, title: string, artist?: string): MatchTrack {
	const result = appendSelection(createQueue([]), [id], [{ id, title, artist }]);
	expect(result.added).toBe(1);
	expect(result.skipped).toBe(0);
	expect(result.queue.tracks).toHaveLength(1);
	return result.queue.tracks[0]!;
}

describe('canonical queue find: real metadata must not be mistaken for an id fallback', () => {
	it.each([
		{
			direction: 'decomposed metadata, composed query',
			title: `caf${E_DECOMPOSED}`, query: `caf${E_ACUTE}`
		},
		{
			direction: 'composed metadata, decomposed query',
			title: `caf${E_ACUTE}`, query: `caf${E_DECOMPOSED}`
		}
	])('[CF-Q14] a nonblank title equal to its id stays metadata: $direction', async ({ direction, title, query }) => {
		const matches = await requireMatcher();
		const named = enqueueLibraryItem(title, title);
		expect(named.id).toBe(title);
		expect(named.title).toBe(title);
		await check(`[CF-Q14] ${direction}`, true, () => matches(named, query));
	});

	it.each([
		{
			direction: 'composed title, decomposed artist',
			title: `Caf${E_ACUTE} Night`, artist: `${A_RING_DECOMPOSED}ngstrom Band`,
			query: `caf${E_DECOMPOSED} night ${A_RING}ngstrom`
		},
		{
			direction: 'decomposed title, composed artist',
			title: `Caf${E_DECOMPOSED} Night`, artist: `${A_RING}ngstrom Band`,
			query: `caf${E_ACUTE} night ${A_RING_DECOMPOSED}ngstrom`
		}
	])('[CF-Q15] ordinary metadata boundaries stay canonical: $direction', async ({ direction, title, artist, query }) => {
		const matches = await requireMatcher();
		await check(`[CF-Q15] ${direction}`, true, () =>
			matches({ id: 'ordinary-metadata-id', title, artist }, query)
		);
	});
});
