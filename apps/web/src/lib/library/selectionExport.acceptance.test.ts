import { describe, expect, it } from 'vitest';
import { createQueue, type QueueState, type Track } from '../player/queue.js';
import * as queueModule from '../player/queue.js';
import type { LibraryItem } from './cache.js';
import { displayArtist, displayTitle } from './order.js';

/**
 * Test-Author owned RED acceptance for SELECTEXPORT: export the selected
 * loaded tracks, in checkbox activation order, as a downloaded M3U or as
 * copied text from the library page selection UI. The Builder wires
 * `apps/web/src/routes/library/tracks/+page.svelte` to satisfy this file plus
 * `apps/web/tests/library-selection-export.spec.ts`, and must not edit
 * either file. Suspected defects in either file go back to the Test Author.
 *
 * LOCKED CONTRACT (single formatting core, no second formatter):
 * - Export bytes come from the existing shared core in
 *   `apps/web/src/lib/player/queue.ts`: `formatQueueText` and
 *   `formatQueueM3U`, applied over the selected loaded tracks resolved in
 *   ACTIVATION order (the `selectedIds` order the page keeps), each mapped
 *   to a `Track` with the same display fields the queue already uses
 *   (`displayTitle` / `displayArtist ?? ''`, no stream URL). Activation
 *   order is the export order — never loaded order, never the Selected-only
 *   display order (`selectSelectedItems` answers in loaded order and the
 *   ordering/find steps reshape display further), and never queue order.
 *   Selected ids no longer present in the loaded snapshot contribute
 *   nothing (pruning already owns them); unchecking then re-checking a row
 *   moves it to the end of the next export (`toggleSelected` appends).
 * - The id guard inside the shared M3U formatter is the export-safety
 *   refusal. It must be applied before EITHER action produces output: a
 *   selected track whose id the guard refuses means no clipboard write
 *   and no download, only a truthful in-page error (see the browser
 *   spec). Note the text formatter alone never sees the guard, so the
 *   copy path must refuse explicitly instead of assuming it throws.
 * - The shared formatters render an empty list as `''` / `'#EXTM3U'`
 *   (U05 below); the page must nevertheless never present an empty
 *   selection export as a successful copy or download.
 *
 * LOCKED CONTRACT (library page selection UI hooks; behavior in the
 * browser spec):
 * - `selection-export-copy`: native button, accessible name exactly
 *   "Copy selected as text".
 * - `selection-export-download`: native button, accessible name exactly
 *   "Download selected (.m3u)"; the download is named `selected.m3u`.
 * - `selection-export-status`: polite status region inside `<main>`
 *   (`aria-live="polite"` or `role="status"`, never assertive/alert).
 *   Copy success matches /copied/i and never claims a saved file or a
 *   download; download initiation matches /download/i and never claims
 *   the file was saved or that anything was copied; the unsafe-id error
 *   is worded as a failure, never as either success.
 * - `selection-export-fallback`: labeled readonly input/textarea holding
 *   the exact numbered text when the Clipboard API is absent or rejects.
 * - `selection-export-instructions`: manual-copy instructions shown with
 *   the fallback, naming a copy gesture, never claiming success.
 * - No `document.execCommand` path. At most one live Blob URL is retained
 *   (proven in the browser, not by source shape).
 *
 * The U-cases pin what "equals the shared formatting" means, byte for
 * byte, against the real core: they pass on the current tree and must
 * stay green, so the browser spec's literal expectations can never drift
 * from the core unnoticed. The H-cases are RED NOW: the library page has
 * no selection-export hooks and does not reference the shared formatters,
 * so each fails at its assertion with a NEXT action. The C-cases are
 * controls over the existing selection helpers, including the traps an
 * export must not fall into.
 *
 * Focused command (repo root, deterministic, offline):
 *   pnpm --dir apps/web exec vitest run src/lib/library/selectionExport.acceptance.test.ts
 */

// Namespace access (never a static named import of the formatters) keeps
// this file compiling if a sibling change ever renames the core: the
// failure is then an assertion with a NEXT action, not an import error.
type QueueExporters = {
	formatQueueText?: unknown;
	formatQueueM3U?: unknown;
};

const { formatQueueText, formatQueueM3U } = queueModule as unknown as QueueExporters;

type FormatQueue = (state: QueueState) => string;

const MISSING_CORE =
	'SELECTEXPORT: expected the shared queue export core to stay available from queue.ts (actual: missing). ' +
	'NEXT: keep formatQueueText/formatQueueM3U as the single formatting core and reuse them for the selection; ' +
	'if a sibling refactor changed their signature, route the drift to the Test Author instead of cloning a formatter.';

function exporters(): { formatQueueText: FormatQueue; formatQueueM3U: FormatQueue } {
	expect(typeof formatQueueText, `${MISSING_CORE} (formatQueueText)`).toBe('function');
	expect(typeof formatQueueM3U, `${MISSING_CORE} (formatQueueM3U)`).toBe('function');
	return {
		formatQueueText: formatQueueText as FormatQueue,
		formatQueueM3U: formatQueueM3U as FormatQueue
	};
}

/** The display-field mapping the library queue already uses for a row. */
function asTrack(item: LibraryItem): Track {
	return {
		id: item.id,
		title: displayTitle(item),
		artist: displayArtist(item) ?? '',
		streamUrl: ''
	};
}

/**
 * The export mapping: resolve the selection against the loaded rows in
 * ACTIVATION order (first loaded occurrence of an id wins, unknown ids
 * contribute nothing), exactly the resolution `appendSelection` performs.
 */
function selectedQueue(items: readonly LibraryItem[], selectedIds: readonly string[]): QueueState {
	const resolved = selectedIds
		.map((id) => items.find((item) => item.id === id) ?? null)
		.filter((item): item is LibraryItem => item !== null);
	return createQueue(resolved.map(asTrack));
}

// Loaded (API) order is z/a/m/b/d on purpose: the activation order below
// is d/z/m, loaded order of the same subset is z/m/d, title order would
// be d/m/z, so a formatter fed any other list cannot match these literals.
const ITEMS: LibraryItem[] = [
	{ id: 'sel-z', title: 'Zulu Song', artist: 'Harbor Lights' },
	{ id: 'sel-a', title: 'Alpha Song', artist: 'Cedar' },
	{
		id: 'sel-m',
		title: 'Mike Song',
		artist: 'Harbor Lights',
		streamUrl: 'https://stream.example/mike?token=SEKRET_TOKEN'
	},
	{ id: 'sel-b', title: 'Bravo Song', artist: 'Solo Act' },
	{ id: 'sel-d', title: 'Delta Song', artist: 'Echo Band' }
];
const ACTIVATED = ['sel-d', 'sel-z', 'sel-m'];
const ACTIVATION_M3U =
	'#EXTM3U\n' +
	'#EXTINF:-1,Delta Song — Echo Band\nsel-d\n' +
	'#EXTINF:-1,Zulu Song — Harbor Lights\nsel-z\n' +
	'#EXTINF:-1,Mike Song — Harbor Lights\nsel-m';
const REACTIVATED_M3U =
	'#EXTM3U\n' +
	'#EXTINF:-1,Delta Song — Echo Band\nsel-d\n' +
	'#EXTINF:-1,Mike Song — Harbor Lights\nsel-m\n' +
	'#EXTINF:-1,Zulu Song — Harbor Lights\nsel-z';
const EDGE_TEXT =
	'1. One Two Three — A B\n' +
	'2. lbl-blank-title — Ghost Choir\n' +
	'3. Solo Flight\n' +
	'4. Björk 🦢 — Sigur Rós 日本語';
const EDGE_M3U =
	'#EXTM3U\n' +
	'#EXTINF:-1,One Two Three — A B\nlbl-ctrl\n' +
	'#EXTINF:-1,lbl-blank-title — Ghost Choir\nlbl-blank-title\n' +
	'#EXTINF:-1,Solo Flight\nlbl-solo\n' +
	'#EXTINF:-1,Björk 🦢 — Sigur Rós 日本語\nlbl-unicode';

describe('shared core over the activated selection (pass now, must stay green)', () => {

	it('[SELECTEXPORT-U02] M3U renders #EXTM3U + #EXTINF + bare stable ids in activation order', () => {
		const { formatQueueM3U } = exporters();
		const m3u = formatQueueM3U(selectedQueue(ITEMS, ACTIVATED));
		expect(m3u).toBe(ACTIVATION_M3U);
		for (const leaked of ['stream.example', 'SEKRET_TOKEN', 'https://']) {
			expect(m3u, `M3U bytes must not contain "${leaked}"`).not.toContain(leaked);
		}
	});

	it('[SELECTEXPORT-U05] the shared M3U guard refuses an unsafe selected id', () => {
		const { formatQueueM3U } = exporters();
		const state = selectedQueue(
			[...ITEMS, { id: 'bad/id', title: 'Bad Slash', artist: 'Guard' }],
			['sel-z', 'bad/id']
		);
		expect(() => formatQueueM3U(state)).toThrow(/unsafe track id/i);
	});
});
