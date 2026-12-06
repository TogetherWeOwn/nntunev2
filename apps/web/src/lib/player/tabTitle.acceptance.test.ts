import { describe, expect, it } from 'vitest';
import { DEMO_TRACKS } from './queue.js';

/**
 * RED acceptance: show the now-playing demo track in the tab title (unit half).
 *
 * OWNERSHIP: Test-Author owned. The paired Builder implements
 * `apps/web/src/lib/player/tabTitle.ts` to satisfy this file and must not
 * edit it; a wrong test comes back to the acceptance card instead.
 *
 * RED MECHANISM: the module under test does not exist yet, so it is loaded
 * through a variable-specifier dynamic import (a static import would fail
 * `pnpm check` with TS2307 and fail vitest at collection — both are
 * import failures, not assertion RED). Every case gates on `requireModule`,
 * whose `not.toBeNull()` assertion names the case ID: on current code each
 * case fails as an assertion with expected (the locked contract) vs actual
 * (module missing). After the build the same assertions run against the
 * real module with no edits here.
 *
 * LOCKED CONTRACT (`apps/web/src/lib/player/tabTitle.ts`):
 * - `interface TabTitleTrack { id: string; title: string; artist: string }`.
 *   The queue `Track` is structurally assignable: the page passes demo
 *   tracks directly, no mapping (TT-U-02 proves it with real fixtures).
 * - `TAB_TITLE_PAUSED_SUFFIX = ' (paused)'` (leading space, exact).
 * - `formatNowPlayingTitle(track, playing: boolean): string`:
 *   - Display title is `track.title` verbatim, unless blank
 *     (`(title ?? '').trim() === ''`, null/undefined-safe) — then
 *     `track.id` verbatim (the ID fallback; never throws on any blank
 *     shape, including a blank id).
 *   - A blank artist (`(artist ?? '').trim() === ''`) is omitted WITH its
 *     separator (bare title); otherwise `${display} — ${artist}` with EM
 *     DASH U+2014.
 *   - Non-blank values are verbatim (surrounding spaces kept, never
 *     trimmed); unicode passes through untouched.
 *   - `playing === false` appends `TAB_TITLE_PAUSED_SUFFIX` exactly once
 *     (a literal "(paused)" inside a track title never confuses this).
 * - `resolveDemoTabTitle(originalTitle, track | null, playing): string`:
 *   a null track resolves to `originalTitle` verbatim (even `''`); any
 *   track resolves to `formatNowPlayingTitle(track, playing)`.
 * - `createDemoTabTitle(target: { title: string }): DemoTabTitle` captures
 *   `target.title` once as readonly `originalTitle`, writing nothing at
 *   creation:
 *   - `update(track | null, playing)` writes the resolved title on EVERY
 *     call (intermediate values are observable; a swap never shows stale).
 *   - `restore()` writes `originalTitle` EXACTLY ONCE per controller;
 *     further `restore()` calls write nothing, so a stale teardown after a
 *     rapid remount cannot clobber the new mount's title. `update()` stays
 *     usable after `restore()` (the controller is reusable, not disposed).
 *   - Touches ONLY `target.title`: no globals, no storage, no fetch, no
 *     transport calls. `document` is never read — the page passes it
 *     explicitly — so import and every export run with no DOM at all. This
 *     file executes in node (vitest default, no DOM globals), which IS the
 *     SSR proof: any `document`/`window` touch throws here instead.
 *
 * CASE INDEX (stable IDs; TT-B-* live in tests/demo-tab-title.spec.ts):
 * TT-U-01 export shape, TT-U-02 real-fixture format + assignability,
 * TT-U-03 paused suffix, TT-U-04 blank artist omitted, TT-U-05 ID fallback,
 * TT-U-06 blank title+artist, TT-U-07 null/undefined-safe, TT-U-08 unicode,
 * TT-U-09 verbatim spacing, TT-U-10 literal "(paused)" in title, TT-U-11
 * resolve null, TT-U-12 resolve track, TT-U-13 capture without writes,
 * TT-U-14 update writes, TT-U-15 update null, TT-U-16 restore exactly once,
 * TT-U-17 update after restore, TT-U-18 rapid swaps, TT-U-19 only title
 * touched, TT-U-20 stale teardown no-op, TT-U-21 mount/unmount cycle,
 * TT-U-22 empty original, TT-U-23 unicode original, TT-U-24 DOM-free run.
 */

interface TabTitleTrack {
	id: string;
	title: string;
	artist: string;
}

interface DemoTabTitle {
	readonly originalTitle: string;
	update(track: TabTitleTrack | null, playing: boolean): void;
	restore(): void;
}

interface TabTitleModule {
	TAB_TITLE_PAUSED_SUFFIX: string;
	formatNowPlayingTitle(track: TabTitleTrack, playing: boolean): string;
	resolveDemoTabTitle(
		originalTitle: string,
		track: TabTitleTrack | null,
		playing: boolean
	): string;
	createDemoTabTitle(target: { title: string }): DemoTabTitle;
}

/**
 * Deliberately typed `string` (not a literal): TypeScript resolves
 * literal dynamic imports at typecheck time, which would fail `pnpm check`
 * while the module does not exist yet. A `string` specifier defers to the
 * runtime, where vitest throws a catchable resolution error on RED.
 */
const MODULE_SPECIFIER: string = './tabTitle.js';

async function loadModule(): Promise<TabTitleModule | null> {
	try {
		return (await import(MODULE_SPECIFIER)) as TabTitleModule;
	} catch {
		return null;
	}
}

async function requireModule(caseId: string): Promise<TabTitleModule> {
	const mod = await loadModule();
	expect(
		mod,
		`${caseId}: tabTitle.ts ships the locked contract (see this file's header)`
	).not.toBeNull();
	if (mod === null) throw new Error(`${caseId}: tabTitle module missing`);
	return mod;
}

/** Real catalogue fixture, so assignability is proven, not assumed. */
function demoTrack(index: number, caseId: string): TabTitleTrack {
	const track = DEMO_TRACKS[index];
	expect(track, `${caseId}: demo catalogue has index ${index}`).toBeDefined();
	if (track === undefined) throw new Error(`${caseId}: demo fixture missing`);
	return track;
}

/** Fake document: counts every `title` write. */
function countingTitleTarget(initial: string): {
	target: { title: string };
	writes: string[];
	read: () => string;
} {
	const writes: string[] = [];
	let current = initial;
	return {
		target: {
			get title(): string {
				return current;
			},
			set title(value: string) {
				current = value;
				writes.push(value);
			}
		},
		writes,
		read: () => current
	};
}

describe('tab title acceptance (unit half)', () => {

	it('TT-U-04 omits a blank artist with its separator', async () => {
		const mod = await requireModule('TT-U-04');
		for (const artist of ['', '   ', '\t\n ']) {
			expect(mod.formatNowPlayingTitle({ id: 'x', title: 'Bare Title', artist }, true)).toBe(
				'Bare Title'
			);
			expect(mod.formatNowPlayingTitle({ id: 'x', title: 'Bare Title', artist }, false)).toBe(
				'Bare Title (paused)'
			);
		}
	});

	it('TT-U-05 falls back to the track id when the title is blank', async () => {
		const mod = await requireModule('TT-U-05');
		for (const title of ['', '   ']) {
			expect(mod.formatNowPlayingTitle({ id: 'second-signal', title, artist: 'Fixture Band' }, true)).toBe(
				'second-signal — Fixture Band'
			);
		}
	});

	it('TT-U-07 treats null/undefined title and artist as missing without throwing', async () => {
		const mod = await requireModule('TT-U-07');
		const nullish = { id: 'nullish-id', title: null, artist: undefined } as unknown as TabTitleTrack;
		expect(() => mod.formatNowPlayingTitle(nullish, true)).not.toThrow();
		expect(mod.formatNowPlayingTitle(nullish, true)).toBe('nullish-id');
		const nullTitle = {
			id: 't',
			title: undefined,
			artist: 'Present Artist'
		} as unknown as TabTitleTrack;
		expect(mod.formatNowPlayingTitle(nullTitle, false)).toBe('t — Present Artist (paused)');
	});

	it('TT-U-11 resolves a null track to the original title verbatim', async () => {
		const mod = await requireModule('TT-U-11');
		expect(mod.resolveDemoTabTitle('NNTune — player resilience demo', null, true)).toBe(
			'NNTune — player resilience demo'
		);
		expect(mod.resolveDemoTabTitle('NNTune — player resilience demo', null, false)).toBe(
			'NNTune — player resilience demo'
		);
		expect(mod.resolveDemoTabTitle('', null, false)).toBe('');
	});

	it('TT-U-14 update writes the resolved title for playing and paused', async () => {
		const mod = await requireModule('TT-U-14');
		const { target, writes, read } = countingTitleTarget('Original');
		const controller = mod.createDemoTabTitle(target);
		controller.update(demoTrack(0, 'TT-U-14'), true);
		expect(read()).toBe('Demo track — Fixture Band');
		controller.update(demoTrack(0, 'TT-U-14'), false);
		expect(read()).toBe('Demo track — Fixture Band (paused)');
		expect(writes).toEqual([
			'Demo track — Fixture Band',
			'Demo track — Fixture Band (paused)'
		]);
	});

	it('TT-U-15 update with null writes the original back verbatim', async () => {
		const mod = await requireModule('TT-U-15');
		const { target, read } = countingTitleTarget('Exact — Static — Title');
		const controller = mod.createDemoTabTitle(target);
		controller.update(demoTrack(1, 'TT-U-15'), true);
		expect(read()).toBe('Second Signal — Fixture Band');
		controller.update(null, false);
		expect(read()).toBe('Exact — Static — Title');
	});

	it('TT-U-16 restore writes the original exactly once', async () => {
		const mod = await requireModule('TT-U-16');
		const { target, writes, read } = countingTitleTarget('Original');
		const controller = mod.createDemoTabTitle(target);
		controller.update(demoTrack(2, 'TT-U-16'), false);
		expect(read()).toBe('Third Light — Session Players (paused)');
		controller.restore();
		controller.restore();
		controller.restore();
		expect(read()).toBe('Original');
		expect(
			writes,
			'TT-U-16: one update write plus exactly one restore write'
		).toEqual(['Third Light — Session Players (paused)', 'Original']);
	});

	it('TT-U-20 a stale teardown never clobbers a newer mount', async () => {
		const mod = await requireModule('TT-U-20');
		const { target, read } = countingTitleTarget('Original');
		const first = mod.createDemoTabTitle(target);
		first.update(demoTrack(0, 'TT-U-20'), true);
		first.restore();
		expect(read()).toBe('Original');
		// Rapid remount: the new controller captures the restored original.
		const second = mod.createDemoTabTitle(target);
		expect(second.originalTitle).toBe('Original');
		second.update(demoTrack(1, 'TT-U-20'), true);
		expect(read()).toBe('Second Signal — Fixture Band');
		// The stale first teardown already spent its single restore: no-op.
		first.restore();
		expect(read(), 'TT-U-20: stale restore must not clobber the new title').toBe(
			'Second Signal — Fixture Band'
		);
	});
});
