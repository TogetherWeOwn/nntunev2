import { expect, test } from 'vitest';
import { lateWrites } from './late-writes.js';

const sources = import.meta.glob<string>(['/src/**/*.{svelte,ts}', '!/src/**/*.test.ts', '!/src/**/*.d.ts'], { query: '?raw', import: 'default', eager: true });
const FIX = `Each line does this after a wait, when the member may have picked another song, clicked again, left or signed out.
Ask first, after the wait and before the line: \`if (signal.aborted) return\` where the work has a signal, \`if (at !== epoch) return\` in an
account store, \`if (!alive) return\` where onDestroy clears it, or \`if (!isLatest()) return\` with \`claim = latest()\` from src/lib/latest.ts.`;

test('nothing sets state, plays or navigates after a wait without asking whether it is still wanted', () => {
	const found = Object.entries(sources).flatMap(([file, source]) => lateWrites(source, file).map(({ line, does }) => `apps/web${file}:${line} ${does}`));
	expect(found, FIX).toEqual([]);
});

const does = (script: string) => lateWrites(`<script lang="ts">${script}</script>`, 'Page.svelte').map((write) => write.does);

test('#638: checkout opened after the member had left the page', () => {
	const buy = (check: string) => `let busy = $state(false); let alive = true;
		async function buy() { if (busy) return; busy = true; try { const url = await startCheckout(); ${check} window.location.href = url; } catch { busy = false; } }`;
	expect(does(buy(''))).toEqual(['leaves the page']);
	expect(does(buy('if (!alive) return;'))).toEqual([]);
});

test('#3185: a slow radio replaced the song the member picked meanwhile', () => {
	const radio = (check: string) => `async function start(player, seeds) { const isLatest = claimPlay(); const songs = await readRadio(seeds); ${check} await playTracks(player, songs); }`;
	expect(does(radio(''))).toEqual(['starts a song']);
	expect(does(radio('if (!isLatest()) return;'))).toEqual([]);
});

test.each([
	['.then', `$effect(() => { read(id).then((next) => { view = next; }); });`, `$effect(() => { read(id, signal).then((next) => { if (!signal.aborted) view = next; }); });`],
	['an error that arrives late', `async function load() { try { view = 1; await read(); } catch { view = 2; } finally { view = 3; } }`,
		`async function load() { try { view = 1; await read(); } catch { if (signal.aborted) return; view = 2; } finally { if (!signal.aborted) view = 3; } }`],
	['a second wait', `async function load() { await a(); if (signal.aborted) return; await b(); view = 1; }`, `async function load() { await a(); await b(); if (signal.aborted) return; view = 1; }`],
	['a helper that sets it', `const show = (next) => { view = next; }; async function load() { show(await read()); }`,
		`const show = (next) => { view = next; }; async function load() { const next = await read(); if (at === epoch) show(next); }`],
	['the branch for work that is no longer wanted', `async function load() { await read(); if (at === epoch) return; view = 1; }`, `async function load() { await read(); if (at !== epoch) return; view = 1; }`]
])('finds state set after a wait: %s', (_, wrong, right) => {
	const outside = `let view = $state(0); let epoch = 0; let abort = new AbortController(); const { signal } = abort;`;
	expect(does(outside + wrong)).not.toEqual([]);
	expect(does(outside + right)).toEqual([]);
});

test.each([
	['one run at a time', `let busy = $state(false); async function save() { if (busy) return; busy = true; await send(); busy = false; }`],
	['a component that import() loads', `let Panel = $state.raw(); $effect(() => { void import('./Panel.svelte').then((view) => (Panel = view.default)); });`],
	['state that one onMount sets', `let settled = $state(false); onMount(() => void load().then(() => (settled = true)));`],
	['a failure notice', `let failed = $state(false); async function save() { failed = false; await send().catch(() => { failed = true; }); }`],
	['the way out after signing out', `async function out() { await logout(); window.location.href = '/login'; }`]
])('leaves alone: %s', (_, script) => expect(does(script)).toEqual([]));
