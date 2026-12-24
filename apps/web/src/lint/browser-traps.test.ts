import { expect, test } from 'vitest';
import { browserTraps } from './browser-traps.js';

const sources = import.meta.glob<string>(['/src/**/*.{svelte,ts}', '!/src/**/*.test.ts', '!/src/**/*.d.ts', '!/src/lint/**'], { query: '?raw', import: 'default', eager: true });
const FIX = `Site storage throws as soon as it is read when the member blocks it: use browserStorage() from src/lib/library/cache.ts, or read
it inside a try with a catch. slice() can leave half an emoji: use Array.from(text).slice(0, max).join('').`;
/** Cuts from before this check. Each allows one, and no new ones. */
const KNOWN = [
	'/src/lib/library/member-playlists.svelte.ts name.trim().slice(0, MAX_PLAYLIST_NAME)',
	'/src/lib/library/saved.svelte.ts item.title.slice(0, 300)',
	'/src/lib/library/saved.svelte.ts item.subtitle.slice(0, 300)'
];

test('nothing new reads site storage unguarded or cuts an emoji in half', { timeout: 30_000 }, () => {
	const known = [...KNOWN];
	const found = Object.entries(sources).flatMap(([file, source]) => browserTraps(source, file).flatMap(({ line, does, code }) => {
		const at = known.indexOf(`${file} ${code}`);
		return at < 0 ? [`apps/web${file}:${line} ${does}`] : (known.splice(at, 1), []);
	}));
	expect(found, FIX).toEqual([]);
});

const does = (script: string) => browserTraps(`<script lang="ts">${script}</script>`, 'Page.svelte').map((trap) => trap.does);

test.each([
	['#54', 'function changed() { clearSnapshot(window.sessionStorage); items = []; }', 'function changed() { clearSnapshot(browserStorage("session")); items = []; }'],
	['#688', 'onMount(() => { speed = createPlaybackSpeed({ storage: localStorage, audio }); });', 'onMount(() => { try { store = localStorage; } catch { store = memory(); } });'],
	['a callback that runs after the try', 'try { onMount(() => { read(localStorage); }); } catch {}', 'try { keys.map((key) => localStorage.getItem(key)); } catch {}'],
	['a try that only cleans up', 'try { read(localStorage); } finally { done(); }', 'read(deps.sessionStorage()); const own = { sessionStorage: () => null };'],
	['a helper with an open caller', 'const saved = () => localStorage.getItem(KEY); try { saved(); } catch {} saved();', 'const saved = () => localStorage.getItem(KEY); try { saved(); } catch {}'],
	['a helper other files call', 'export function saved() { return localStorage.getItem(KEY); } try { saved(); } catch {}', 'async function load() { list = localStorage.getItem(KEY); } load().catch(() => {});'],
	['an arrow helper other files call', 'export const saved = () => localStorage.getItem(KEY); try { saved(); } catch {}', 'const saved = (key) => localStorage.getItem(key); try { keys.map(saved); } catch {}'],
	['a read before the promise has its catch', 'Promise.resolve(localStorage).catch(() => {});', 'ready.then(() => localStorage.getItem(KEY)).catch(() => {});']
])('finds unguarded storage: %s', (_, wrong, right) => {
	expect(does(wrong)).toEqual(['reads site storage outside a try']);
	expect(does(right)).toEqual([]);
});

test.each([
	['#755', 'const status = title.length > 70 ? `${title.slice(0, 69)}…` : title;'],
	['#767', 'const status = `${words} ${title.slice(0, 98 - words.length)}…`;'],
	['#783', 'const title = (target.title.trim() || target.id).slice(0, 60);'],
	['a template', 'const status = `${title} by ${artist}`.slice(0, 99);'],
	['spaces', 'title.slice( 0 , 60)'],
	['a look at the first character only', 'function short() { title.charCodeAt(0); return title.slice(0, 60); }'],
	['a guard in another function', 'const last = () => title.charCodeAt(59); const short = () => title.slice(0, MAX_TITLE);']
])('finds a cut through text: %s', (_, wrong) => expect(does(wrong)).toEqual(['cuts text with slice']));

test.each([
	'Array.from(title).slice(0, 60).join("")',
	'tracks.slice(0, 5)',
	'slice(0, 60)',
	'title.slice(0, -1)',
	'title.slice(0, title.length - suffix.length)',
	'const at = title.indexOf(" ("); title.slice(0, at)',
	'title.slice(0, title.indexOf(" - ") + 1)',
	'name.slice(0, 4) === "The "',
	'title.split(" ").slice(0, 3)',
	'deadline.slice(0, 10)',
	'function short() { const end = title.charCodeAt(59) >> 10 === 54 ? 59 : 60; return title.slice(0, end); }'
])('leaves %s alone', (right) => expect(does(right)).toEqual([]));
