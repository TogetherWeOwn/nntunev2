import { describe, expect, it } from 'vitest';

import type { LibraryItem } from './cache.js';
import { filterLibraryItems } from './filter.js';
import { orderLibraryItems } from './order.js';
import * as selectionModule from './selection.js';

/**
 * Acceptance: review only selected tracks — pure projection half.
 *
 * OWNERSHIP: this file is acceptance-owned. The paired build makes these
 * tests pass WITHOUT editing this file; a wrong test comes back to the
 * acceptance lane instead. The mocked-browser half is
 * `apps/web/tests/library-selected-view.spec.ts`.
 *
 * Contract the build must provide — ONE pure, nonmutating projection the
 * library page, the existing Append selected action and any displayed-tracks
 * action all consume (no duplicate selected-list derivation in a component):
 * - `selectSelectedItems(items, selectedIds)` exported from EITHER the
 *   existing `apps/web/src/lib/library/selection.ts` (preferred: the module
 *   that already owns the selected-ID helpers) OR a new
 *   `apps/web/src/lib/library/selected-view.ts`. The loader below checks
 *   `selection.js` first, then `selected-view.js`, so the build picks one
 *   home without touching this file.
 * - Signature: `(items: readonly LibraryItem[], selectedIds: readonly string[])
 *   => LibraryItem[]` — items first, matching `filterLibraryItems(items,
 *   query)` and `orderLibraryItems(items, order)` so the three pure steps
 *   compose in one pipeline.
 * - Keeps exactly the rows whose `id` is a member of `selectedIds`, in the
 *   ORDER OF THE INPUT LIST (the canonical loaded snapshot as handed in),
 *   never in selection activation order. Display order must not silently
 *   become append order: Append selected keeps its existing activation-order
 *   contract, pinned in the browser half.
 * - Exact, case-sensitive ID membership. Selected IDs absent from the input
 *   (unknown or pruned) contribute nothing. Duplicate selected IDs never
 *   duplicate a row. The projection never dedupes the snapshot itself: two
 *   loaded rows sharing a selected ID both survive, in input order (queue
 *   dedupe stays the append path's job).
 * - Non-string or empty selected entries are ignored without throwing.
 * - Always a NEW array holding the SAME object references; neither input
 *   (array, items, or selected IDs) is mutated — frozen inputs are safe.
 * - Pure: no storage, network, clock, randomness, or `window`.
 *
 * RED shape: every SV-U case loads the projection through `requireProject`,
 * which turns a missing export into an assertion failure naming both
 * canonical pointers — RED means the behavior is missing, never that the
 * harness cannot load. The `selected-view.js` specifier is deliberately a
 * `string` variable so TypeScript defers resolution to runtime and
 * `pnpm check` stays green before that optional file exists. The
 * no-module-required self-checks below pass on the bare baseline.
 *
 * Case IDs (stable): SV-U01 loaded order over activation order, SV-U02
 * unknown/pruned and duplicate IDs, SV-U03 empty inputs, SV-U04 exact
 * membership and invalid entries, SV-U05 immutability and identity, SV-U06
 * find composition, SV-U07 ordering composition.
 *
 * Focused command (repo root, deterministic, offline):
 *   pnpm --dir apps/web exec vitest run src/lib/library/selected-view-acceptance.test.ts
 */

type ProjectFn = (items: readonly LibraryItem[], selectedIds: readonly string[]) => LibraryItem[];

const ALT_SPECIFIER: string = './selected-view.js';

async function loadProject(): Promise<ProjectFn | undefined> {
	const fromSelection = (selectionModule as unknown as Record<string, unknown>)[
		'selectSelectedItems'
	];
	if (typeof fromSelection === 'function') return fromSelection as ProjectFn;
	try {
		const created: unknown = await import(ALT_SPECIFIER);
		const fn = (created as Record<string, unknown>)['selectSelectedItems'];
		if (typeof fn === 'function') return fn as ProjectFn;
	} catch {
		// Optional module not created: the export is simply missing.
	}
	return undefined;
}

const MISSING =
	'missing behavior: implement selectSelectedItems(items, selectedIds) in ' +
	'apps/web/src/lib/library/selection.ts (preferred) or ' +
	'apps/web/src/lib/library/selected-view.ts — contract header of ' +
	'apps/web/src/lib/library/selected-view-acceptance.test.ts';

async function requireProject(caseId: string): Promise<ProjectFn> {
	const fn = await loadProject();
	expect(fn, `${caseId}: ${MISSING}`).toBeDefined();
	return fn as ProjectFn;
}

const ids = (items: readonly LibraryItem[]) => items.map((item) => item.id);

// Loaded order is deliberately neither title order nor any activation order
// used below, so a sorted or activation-ordered projection fails loudly.
const LOADED: readonly LibraryItem[] = [
	{ id: 'sv-zulu', title: 'Zulu Song', artist: 'Harbor Lights' },
	{ id: 'sv-alpha', title: 'Alpha Song', artist: 'Solo Act' },
	{ id: 'sv-mike', title: 'Mike Song', artist: 'Harbor Lights' },
	{ id: 'sv-bravo', title: 'Bravo Song', artist: 'Solo Act' },
	{ id: 'sv-delta', title: 'Delta Song', artist: 'Echo Band' }
];

describe('selected-only pure projection', () => {
	it('[SV-U01] keeps a noncontiguous selection in loaded-list order, never activation order', async () => {
		const project = await requireProject('SV-U01');
		// Activation order (how the boxes were checked) runs against loaded
		// order at every step; the projection must follow the loaded list.
		const activated = ['sv-delta', 'sv-zulu', 'sv-mike'];
		expect(ids(project(LOADED, activated))).toEqual(['sv-zulu', 'sv-mike', 'sv-delta']);
		// The same membership activated in another order renders identically.
		expect(ids(project(LOADED, ['sv-mike', 'sv-delta', 'sv-zulu']))).toEqual([
			'sv-zulu',
			'sv-mike',
			'sv-delta'
		]);
		expect(ids(project(LOADED, ['sv-bravo']))).toEqual(['sv-bravo']);
	});

	it('[SV-U02] ignores unknown/pruned and duplicate selected IDs without duplicating rows', async () => {
		const project = await requireProject('SV-U02');
		expect(ids(project(LOADED, ['sv-mike', 'sv-not-loaded', 'sv-pruned', 'sv-zulu']))).toEqual([
			'sv-zulu',
			'sv-mike'
		]);
		expect(ids(project(LOADED, ['sv-mike', 'sv-mike', 'sv-mike']))).toEqual(['sv-mike']);
		// The projection does not dedupe the snapshot: both loaded rows that
		// carry a selected ID survive, in input order.
		const withDuplicateLoaded = [
			{ id: 'sv-zulu', title: 'Zulu Song' },
			{ id: 'sv-other', title: 'Other Song' },
			{ id: 'sv-zulu', title: 'Zulu Song (second copy)' }
		];
		const kept = project(withDuplicateLoaded, ['sv-zulu']);
		expect(kept.map((item) => item.title)).toEqual(['Zulu Song', 'Zulu Song (second copy)']);
		expect(kept[0]).toBe(withDuplicateLoaded[0]);
		expect(kept[1]).toBe(withDuplicateLoaded[2]);
	});
});
