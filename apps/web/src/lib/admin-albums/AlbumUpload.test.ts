import { describe, expect, it, vi } from 'vitest';
import ts from 'typescript';
import * as albums from '#lib/api/albums.js';

const sources = import.meta.glob('./AlbumUpload.svelte', { query: '?raw', import: 'default', eager: true }) as Record<string, string>;

type Picked = { name: string; size: number };
type Page = {
	dropped(event: object): Promise<void>;
	chosenFiles(event: object): void;
	clear(message?: string): void;
	publish(): Promise<void>;
	publication(): { edition: string; selected?: albums.Selected; result: string };
	read(): { names: string[]; error: string; progress: string };
};

const flush = () => new Promise((resolve) => setTimeout(resolve, 0));
const file = (name: string): Picked => ({ name, size: 1 });
const fileEntry = (path: string) => ({ isFile: true, isDirectory: false, fullPath: `/${path}`, file: (resolve: (file: Picked) => void) => resolve(file(path)) });

/** A dropped folder that lists nothing until `list()`, and can't be read after `fail()`. It lists one file at a time, as a browser may. */
function folder(name: string, ...tracks: string[]) {
	const listed = Promise.withResolvers<void>();
	const left = tracks.map((track) => fileEntry(`${name}/${track}`));
	const readEntries = (resolve: (batch: object[]) => void, reject: (cause: unknown) => void) =>
		void listed.promise.then(() => resolve(left.splice(0, 1)), reject);
	return {
		entry: { isFile: false, isDirectory: true, fullPath: `/${name}`, createReader: () => ({ readEntries }) },
		list: async () => { listed.resolve(); await flush(); },
		fail: async () => { listed.reject(new DOMException('gone', 'NotFoundError')); await flush(); }
	};
}

/** Runs the page's own script on made-up files. `asked` is each check it sent, as the names of the files checked. Each step ends after its `wait`. */
function mount(
	wait: (step: 'read' | 'match' | 'complete') => Promise<void> | undefined = () => undefined,
	props: object = {},
	matched?: albums.ListedRelease
) {
	const source = sources['./AlbumUpload.svelte'];
	const start = source.indexOf('>', source.indexOf('<script')) + 1;
	const parsed = ts.createSourceFile('upload.ts', source.slice(start, source.indexOf('</script', start)), ts.ScriptTarget.Latest, true);
	const body = parsed.statements.filter((node) => !ts.isImportDeclaration(node)).map((node) => node.getText(parsed)).join('\n')
		.replace(/^const (release|blockers) = \$derived/gm, 'let $1 = $derived');
	const compiled = ts.transpileModule(body, { compilerOptions: { target: ts.ScriptTarget.ES2022, module: ts.ModuleKind.ESNext } }).outputText;
	const asked: string[][] = [];
	const editions: string[][] = [];
	const left = { unmount: () => {}, signOut: () => {} };
	let disposed = false;
	const fence = { run: async <T>(work: () => T) => work() };
	const bindings = {
		...albums, ApiClient: class {}, PUBLIC_API_BASE_URL: '', LIBRARY_AUTH_TRANSITION_KEY: 'k',
		readFlac: async ({ name }: Picked) => {
			await wait('read');
			return { audio: { sha256: name }, comments: [] };
		},
		identifyAlbum: async (_: unknown, audio: { sha256: string }[], releases: string[]) => {
			editions.push(releases);
			asked.push(audio.map(({ sha256 }) => sha256));
			await wait('match');
			return {
				files: audio.map(({ sha256 }) => matched && sha256 === '1.flac'
					? matched.tracks.map(({ disc, track }) => ({ release: matched.release, disc, track })) : []),
				releases: matched ? [matched] : []
			};
		},
		uploadTrack: async (_: unknown, release: string, { disc, track }: albums.AlbumPosition) =>
			({ release, disc, track, state: 'held' }),
		completeAlbum: async (_: unknown, release: string) => {
			await wait('complete');
			return { release, tracks: 1, fulfilled: [], open: [] };
		},
		observeAccountSession: () => ({ prepare() {}, capture: async () => disposed ? undefined : fence, dispose: () => { disposed = true; } }),
		subscribeLocalAuthTransition: (signedOut: () => void) => { left.signOut = signedOut; return () => {}; },
		onMount: (work: () => () => void) => { left.unmount = work(); },
		document: { activeElement: null },
		$props: () => props,
		$bindable: <T>(value: T) => value,
		$state: Object.assign(<T>(value: T) => value, { raw: <T>(value: T) => value }),
		$derived: <T>(value: T) => value
	};
	const page = new Function(...Object.keys(bindings), `
		${compiled}
		return {
			dropped, chosenFiles, clear,
			publish: () => {
				// The script harness doesn't update Svelte's derived values when identification finishes.
				release = identified?.releases.find((option) => option.release === edition);
				blockers = release ? blocked(release) : [];
				return publish();
			},
			publication: () => ({ edition, selected, result }),
			read: () => ({ names: entries.map(({ name }) => name), error, progress })
		};
	`)(...Object.values(bindings)) as Page;
	return {
		page, asked, editions, left,
		/** `files` is what the browser gives for the drop without listing any folder. */
		drop: (folders: { entry: object }[], files: Picked[] = []) => void page.dropped({
			preventDefault() {}, dataTransfer: { files, items: folders.map(({ entry }) => ({ webkitGetAsEntry: () => entry })) }
		}),
		choose: (...files: Picked[]) => page.chosenFiles({ currentTarget: { files, value: '' } })
	};
}

type Mounted = ReturnType<typeof mount>;

const leaves: [string, (at: Mounted) => void, string][] = [
	['the owner goes to another page', ({ left }) => left.unmount(), ''],
	['the browser hides the page', ({ page }) => page.clear(''), ''],
	['the owner signs out', ({ left }) => left.signOut(), 'Album upload is unavailable. Reload this page to check access again.']
];

describe('a dropped folder that is slow to list', () => {
	const newer: [string, (at: Mounted) => unknown][] = [
		['another folder is dropped', ({ drop }) => { const next = folder('new', '1.flac'); drop([next]); return next.list(); }],
		['files are dropped', ({ drop }) => drop([], [file('new/1.flac')])],
		['files are chosen', ({ choose }) => choose(file('new/1.flac'))]
	];
	for (const [label, select] of newer) {
		for (const end of ['list', 'fail'] as const) {
			it(`is ignored once ${label}, when it ${end}s`, async () => {
				const at = mount();
				const old = folder('old', '1.flac');
				at.drop([old], [file('old.flac')]);
				await select(at);
				await flush();
				await old[end]();
				expect(at.asked).toEqual([['new/1.flac']]);
				expect(at.page.read()).toEqual({ names: ['new/1.flac'], error: '', progress: '' });
			});
		}
	}

	it('does not take the place of a newer folder that is still listing', async () => {
		const reply = Promise.withResolvers<void>();
		const { page, asked, drop } = mount((step) => step === 'match' ? reply.promise : undefined);
		const [old, next] = [folder('old', '1.flac'), folder('new', '1.flac')];
		drop([old]);
		drop([next]);
		await old.list();
		await next.list();
		reply.resolve();
		await flush();
		expect(asked).toEqual([['new/1.flac']]);
		expect(page.read().names).toEqual(['new/1.flac']);
	});

	it.each(leaves)('is ignored once %s', async (_, leave, error) => {
		const at = mount();
		const old = folder('old', '1.flac');
		at.drop([old]);
		leave(at);
		await old.list();
		expect(at.asked).toEqual([]);
		expect(at.page.read()).toEqual({ names: [], error, progress: '' });
	});

	it('is checked whole when nothing newer was selected', async () => {
		const { page, asked, drop } = mount();
		const [one, two] = [folder('disc 1', '1.flac', '2.flac', '10.flac'), folder('disc 2', '1.flac')];
		drop([two, one]);
		await one.list();
		expect(asked).toEqual([]);
		await two.list();
		expect(page.read()).toEqual({ names: ['disc 1/1.flac', 'disc 1/2.flac', 'disc 1/10.flac', 'disc 2/1.flac'], error: '', progress: '' });
	});

	it('leaves the plain files when it can’t be read', async () => {
		const { page, drop } = mount();
		const broken = folder('album', '1.flac');
		drop([broken], [file('1.flac'), file('2.flac')]);
		await broken.fail();
		expect(page.read()).toEqual({ names: ['1.flac', '2.flac'], error: '', progress: '' });
	});
});

describe('folder drops around publication', () => {
	const edition: albums.ListedRelease = {
		release: '00000000-0000-4000-8000-000000000001', title: 'Album', artist: null, year: null,
		tracks: [{ disc: 1, track: 1, title: 'Track', recording: '00000000-0000-4000-8000-000000000002', length_ms: null, original: true }]
	};
	const published = {
		edition: edition.release, selected: 'files', result: 'The album is playable: 1 track. No request is waiting for it.'
	};

	it('ignores a folder dropped while publication is active', async () => {
		const completion = Promise.withResolvers<void>();
		const { page, choose, drop, asked } = mount((step) => step === 'complete' ? completion.promise : undefined, {}, edition);
		choose(file('1.flac'));
		await flush();
		const publishing = page.publish();
		await flush();
		expect(page.read().progress).toBe('Publishing…');

		const late = folder('late', '1.flac');
		const createReader = vi.spyOn(late.entry, 'createReader');
		drop([late]);
		completion.resolve();
		await publishing;
		await late.list();

		expect(createReader).not.toHaveBeenCalled();
		expect(asked).toEqual([['1.flac']]);
		expect(page.publication()).toEqual(published);
	});

	it('keeps the result and edition when an earlier folder finishes listing after publication', async () => {
		const { page, choose, drop, asked } = mount(undefined, {}, edition);
		choose(file('1.flac'));
		await flush();
		const slow = folder('slow', '1.flac');
		drop([slow]);

		await page.publish();
		expect(page.publication()).toEqual(published);
		await slow.list();

		expect(page.publication()).toEqual(published);
		expect(asked).toEqual([['1.flac']]);
	});
});

describe('a check of the chosen files', () => {
	it('names the editions still waited for, however many are already published', async () => {
		const edition = (n: number) => `00000000-0000-4000-8000-${String(n).padStart(12, '0')}`;
		const wanted = Array.from({ length: 9 }, (_, n) => ({ release_mbid: edition(n), place: null, published: n < 8, edition: null }));
		const { editions, choose } = mount(undefined, { request: { kind: 'recording', wanted } });
		choose(file('1.flac'));
		await flush();
		expect(editions).toEqual([[edition(8)]]);
	});

	for (const step of ['read', 'match'] as const) {
		it.each(leaves)(`leaves nothing behind once %s, in the ${step} step`, async (_, leave, error) => {
			const done = Promise.withResolvers<void>();
			const at = mount((now) => now === step ? done.promise : undefined);
			at.choose(file('1.flac'));
			await flush();
			expect(at.page.read().progress).not.toBe('');
			leave(at);
			done.resolve();
			await flush();
			expect(at.page.read()).toEqual({ names: [], error, progress: '' });
		});
	}
});
