import { describe, expect, it } from 'vitest';
import { DEMO_TRACKS } from './queue.js';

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

function demoTrack(index: number, caseId: string): TabTitleTrack {
	const track = DEMO_TRACKS[index];
	expect(track, `${caseId}: demo catalogue has index ${index}`).toBeDefined();
	if (track === undefined) throw new Error(`${caseId}: demo fixture missing`);
	return track;
}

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

	it('TT-U-20 a stale teardown never clobbers a newer mount', async () => {
		const mod = await requireModule('TT-U-20');
		const { target, read } = countingTitleTarget('Original');
		const first = mod.createDemoTabTitle(target);
		first.update(demoTrack(0, 'TT-U-20'), true);
		first.restore();
		expect(read()).toBe('Original');
		const second = mod.createDemoTabTitle(target);
		expect(second.originalTitle).toBe('Original');
		second.update(demoTrack(1, 'TT-U-20'), true);
		expect(read()).toBe('Second Signal — Fixture Band');
		first.restore();
		expect(read(), 'TT-U-20: stale restore must not clobber the new title').toBe(
			'Second Signal — Fixture Band'
		);
	});
});
