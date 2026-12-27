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
	['a read before the promise has its catch', 'Promise.resolve(localStorage).catch(() => {});', 'ready.then(() => localStorage.getItem(KEY)).catch(() => {});'],
	['then, awaited or dropped', 'try { Promise.resolve().then(() => localStorage); } catch {}', 'try { await Promise.resolve().then(() => localStorage); } catch {}'],
	['finally, awaited later or dropped', 'try { ready.finally(() => localStorage.clear()); } catch {}', 'try { const done = ready.finally(() => localStorage.clear()); await done; } catch {}'],
	['a chain, with a catch or dropped', 'try { ready.then(() => localStorage.clear()).finally(done); } catch {}', 'try { ready.then(() => localStorage.clear()).finally(done).catch(report); } catch {}'],
	['an async function that runs at once', 'try { void (async () => { read(localStorage); })(); } catch {}', '(async () => { read(localStorage); })().then(show, report);'],
	['a dropped promise in a return', 'function clear() { try { return void ready.then(() => localStorage.clear()); } catch {} }', 'try { await ready.catch(() => localStorage.clear()); } catch {}'],
	['an async callback', 'try { keys.forEach(async (key) => localStorage.removeItem(key)); } catch {}', 'try { await Promise.all(keys.map(async (key) => localStorage.getItem(key))); } catch {}'],
	['promises that are dropped together', 'try { Promise.all(keys.map((key) => ready.then(() => localStorage.getItem(key)))); } catch {}', 'try { await Promise.all(keys.map((key) => ready.then(() => localStorage.getItem(key)))); } catch {}'],
	['an async helper', 'async function load() { list = localStorage.getItem(KEY); } try { load(); } catch {}', 'async function load() { list = localStorage.getItem(KEY); } try { await load(); } catch {}'],
	['a helper that then calls', 'const saved = () => localStorage.getItem(KEY); try { ready.then(saved); } catch {}', 'const saved = () => localStorage.getItem(KEY); try { waits.push(ready.then(saved)); await Promise.all(waits); } catch {}'],
	['a promise dropped inside a caught one', 'ready.then(() => { next.then(() => localStorage.clear()); }).catch(report);', 'ready.then(() => next.then(() => localStorage.clear())).catch(report);'],
	['a helper that gives back a promise', 'const saved = () => ready.then(() => localStorage.getItem(KEY)); try { saved(); } catch {}', 'const saved = () => ready.then(() => localStorage.getItem(KEY)); saved().catch(report);'],
	['a catch with no handler', 'try { ready.then(() => localStorage).catch(); } catch {}', 'try { await ready.then(() => localStorage).catch(); } catch {}'],
	['a catch that is given undefined', 'ready.then(() => localStorage).catch(undefined);', 'ready.then(() => localStorage).catch(report);'],
	['a then with an undefined handler', 'try { ready.then(() => localStorage).then(done, undefined); } catch {}', 'try { await ready.then(() => localStorage).then(done, undefined); } catch {}'],
	['a then with a null handler', 'try { ready.then(() => localStorage).then(done, null); } catch {}', 'try { ready.then(() => localStorage).then(done, report); } catch {}'],
	['an awaited forEach', 'try { await keys.forEach(async (key) => localStorage.removeItem(key)); } catch {}', 'try { keys.forEach((key) => localStorage.removeItem(key)); } catch {}'],
	['an awaited map', 'try { await keys.map(async (key) => localStorage.removeItem(key)); } catch {}', 'try { await Promise.all(keys.map(async (key) => localStorage.removeItem(key))); } catch {}'],
	['an awaited filter, and a list that is awaited later', 'try { await keys.filter(async (key) => localStorage.getItem(key)); } catch {}', 'try { const waits = await keys.map(async (key) => localStorage.getItem(key)); await Promise.all(waits); } catch {}'],
	['an awaited list', 'try { await [ready.then(() => localStorage)]; } catch {}', 'try { await Promise.all([ready.then(() => localStorage), other]); } catch {}'],
	['a callback that returns its promise', 'try { await keys.map((key) => { return ready.then(() => localStorage.getItem(key)); }); } catch {}', 'try { await Promise.all(keys.map((key) => { return ready.then(() => localStorage.getItem(key)); })); } catch {}'],
	['a list that a caught promise gives', 'ready.then(() => keys.map(async (key) => localStorage.getItem(key))).catch(report);', 'ready.then(() => Promise.all(keys.map(async (key) => localStorage.getItem(key)))).catch(report);'],
	['a list in Promise.all, dropped or settled', 'try { Promise.all(keys.map(async (key) => localStorage.getItem(key))); } catch {}', 'Promise.allSettled(keys.map(async (key) => localStorage.getItem(key)));']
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
	['a look at the first character', 'function short() { title.charCodeAt(0); return title.slice(0, 60); }'],
	['a look with no position', 'function short() { return title.charCodeAt() === 32 ? "" : title.slice(0, 60); }'],
	['a look at another character', 'function short(title) { title.charCodeAt(1); return title.slice(0, 60); }'],
	['a look at another character, with a named length', 'function short(title) { title.charCodeAt(1); return title.slice(0, MAX_TITLE); }'],
	['a check of another character', 'function short(title) { if (title.charCodeAt(1) === 32) skip(); return title.slice(0, 60); }'],
	['a check of another text', 'function short(title) { return artist.charCodeAt(59) >> 10 === 54 ? "" : title.slice(0, 60); }'],
	['a check of a position far from the cut', 'function short(title) { if (title.charCodeAt(60 - 59)) skip(); return title.slice(0, 60); }'],
	['a check far from a named cut', 'function short(title) { if (title.charCodeAt(MAX_TITLE - 40)) skip(); return title.slice(0, MAX_TITLE); }'],
	['a check that leaves out part of the position', 'function short(title) { if (title.charCodeAt(97)) skip(); return title.slice(0, 98 - words.length); }'],
	['a check that leaves out a named part', 'function short(title) { const padding = words.length; if (title.charCodeAt(97) >> 10 === 54) return ""; return title.slice(0, 98 - padding); }'],
	['a check that leaves out a part it was given', 'function short(title, padding) { if (title.charCodeAt(97) >> 10 === 54) return ""; return title.slice(0, 98 - padding); }'],
	['a part that is 1 for another reason', 'function short(title) { const dots = wide ? 1 : 0; if (title.charCodeAt(59) >> 10 === 54) return ""; return title.slice(0, 60 - dots); }'],
	['a correction that another character decides', 'function short(title) { const space = title.charCodeAt(1) === 32 ? 1 : 0; if (title.charCodeAt(59) >> 10 === 54) return ""; return title.slice(0, 60 - space); }'],
	['a correction of more than one', 'function short(title) { return title.slice(0, 98 - (title.charCodeAt(97) >> 10 === 54 ? words.length : 0)); }'],
	['a correction that is set again', 'function short(title) { let cut = title.charCodeAt(97) >> 10 === 54 ? 1 : 0; if (wide) cut = words.length; return title.slice(0, 98 - cut); }'],
	['a correction that a for...of loop repeats', 'function short(title, words) { let cut = 0; for (const word of words) if (title.charCodeAt(59) >> 10 === 54) cut++; return title.slice(0, 60 - cut); }'],
	['a += correction that a loop repeats', 'function short(title, words) { let cut = 0; for (const word of words) if (title.charCodeAt(59) >> 10 === 54) cut += 1; return title.slice(0, 60 - cut); }'],
	['a correction in the header of a loop', 'function short(title, words) { let cut = 0; for (let i = 0; i < words.length && title.charCodeAt(59) >> 10 === 54; i++, cut++); return title.slice(0, 60 - cut); }'],
	['a correction that a while loop repeats', 'function short(title, words) { let cut = 0, left = words.length; while (left--) if (title.charCodeAt(59) >> 10 === 54) cut++; return title.slice(0, 60 - cut); }'],
	['a += correction that a do...while loop repeats', 'function short(title, words) { let cut = 0, left = words.length; do if (title.charCodeAt(59) >> 10 === 54) cut += 1; while (--left > 0); return title.slice(0, 60 - cut); }'],
	['a correction that a callback repeats', 'function short(title, words) { let cut = 0; words.forEach(() => { if (title.charCodeAt(59) >> 10 === 54) cut++; }); return title.slice(0, 60 - cut); }'],
	['a += correction that a callback repeats', 'function short(title, words) { let cut = 0; words.forEach(() => { if (title.charCodeAt(59) >> 10 === 54) cut += 1; }); return title.slice(0, 60 - cut); }'],
	['a correction in a helper that is called twice', 'function short(title, words) { let cut = 0; const fix = () => { if (title.charCodeAt(59) >> 10 === 54) cut++; }; fix(); fix(); return title.slice(0, 60 - cut); }'],
	['a correction that an inner loop repeats', 'function short(titles, words) { const all = []; for (const title of titles) { let cut = 0; for (const word of words) if (title.charCodeAt(59) >> 10 === 54) cut++; all.push(title.slice(0, 60 - cut)); } return all; }'],
	['a correction in a function that calls itself', 'function short(title, words) { let cut = 0; (function fix(n) { if (title.charCodeAt(59) >> 10 === 54) cut++; if (n > 1) fix(n - 1); })(words.length); return title.slice(0, 60 - cut); }'],
	['a correction in a helper that calls itself', 'function short(title, words) { let cut = 0; let left = words.length; const fix = () => { if (title.charCodeAt(59) >> 10 === 54) cut++; if (--left > 0) fix(); }; fix(); return title.slice(0, 60 - cut); }'],
	['a correction in a helper that calls itself by its inner name', 'function short(title, words) { let cut = 0; let left = words.length; const fix = function again() { if (title.charCodeAt(59) >> 10 === 54) cut++; if (--left > 0) again(); }; fix(); return title.slice(0, 60 - cut); }'],
	['a += correction in a helper that calls itself by its inner name', 'function short(title, words) { let cut = 0; let left = words.length; const fix = function again() { if (title.charCodeAt(59) >> 10 === 54) cut += 1; if (--left > 0) again(); }; fix(); return title.slice(0, 60 - cut); }'],
	['a correction in a helper that passes on its inner name', 'function short(title, words) { let cut = 0; let left = words.length; const fix = function again() { if (title.charCodeAt(59) >> 10 === 54) cut++; if (left-- === words.length) words.slice(1).forEach(again); }; fix(); return title.slice(0, 60 - cut); }'],
	['a correction in a helper that calls itself by the name it is called by', 'function short(title, words) { let cut = 0; let left = words.length; const fix = function fix() { if (title.charCodeAt(59) >> 10 === 54) cut++; if (--left > 0) fix(); }; fix(); return title.slice(0, 60 - cut); }'],
	['a correction in a helper that passes on the name it is called by', 'function short(title, words) { let cut = 0; let left = words.length; const fix = function fix() { if (title.charCodeAt(59) >> 10 === 54) cut++; if (left-- === words.length) words.slice(1).forEach(fix); }; fix(); return title.slice(0, 60 - cut); }'],
	['a correction in a field that each new object sets', 'function short(title, words) { let cut = 0; class Entry { adjust = title.charCodeAt(59) >> 10 === 54 ? cut++ : 0; } for (const word of words) new Entry(); return title.slice(0, 60 - cut); }'],
	['a += correction in a helper that calls itself by the name it is called by', 'function short(title, words) { let cut = 0; let left = words.length; const fix = function fix() { if (title.charCodeAt(59) >> 10 === 54) cut += 1; if (--left > 0) fix(); }; fix(); return title.slice(0, 60 - cut); }'],
	['a += correction in a helper that passes on the name it is called by', 'function short(title, words) { let cut = 0; let left = words.length; const fix = function fix() { if (title.charCodeAt(59) >> 10 === 54) cut += 1; if (left-- === words.length) words.slice(1).forEach(fix); }; fix(); return title.slice(0, 60 - cut); }'],
	['a += correction in a field that each new object sets', 'function short(title, words) { let cut = 0; class Entry { adjust = title.charCodeAt(59) >> 10 === 54 ? cut += 1 : 0; } for (const word of words) new Entry(); return title.slice(0, 60 - cut); }'],
	['a correction in a helper that a callback runs', 'function short(title, words) { let cut = 0; const fix = () => { if (title.charCodeAt(59) >> 10 === 54) cut++; }; words.forEach(fix); return title.slice(0, 60 - cut); }'],
	['a correction in a helper that a loop calls', 'function short(title, words) { let cut = 0; const fix = () => { if (title.charCodeAt(59) >> 10 === 54) cut++; }; for (const word of words) fix(); return title.slice(0, 60 - cut); }'],
	['a correction in a helper that may not be called', 'function short(title, words) { let cut = 0; const fix = () => { if (title.charCodeAt(59) >> 10 === 54) cut++; }; if (words.length > 3) fix(); return title.slice(0, 60 - cut); }'],
	['a correction in a loop that may go on', 'function short(title, words) { let cut = 0; for (const word of words) { if (title.charCodeAt(59) >> 10 === 54) cut++; if (word.length > 3) break; } return title.slice(0, 60 - cut); }'],
	['a correction in a loop that goes on before its break', 'function short(title, words) { let cut = 0; for (const word of words) { if (title.charCodeAt(59) >> 10 === 54) { cut++; continue; } break; } return title.slice(0, 60 - cut); }'],
	['a correction before an error that the loop catches', 'function short(title, words) { let cut = 0; for (const word of words) try { if (title.charCodeAt(59) >> 10 === 54) cut++; word.missing(); break; } catch {} return title.slice(0, 60 - cut); }'],
	['a one-time loop in a loop', 'function short(title, words) { let cut = 0; for (const word of words) do { if (title.charCodeAt(59) >> 10 === 54) cut++; } while (false); return title.slice(0, 60 - cut); }'],
	['a correction that waits until after the cut', 'function short(title, words) { let cut = 0; (async () => { await 0; if (title.charCodeAt(59) >> 10 === 54) cut++; })(); return title.slice(0, 60 - cut); }'],
	['a look at the cut that decides nothing', 'function short(title) { title.charCodeAt(59); return title.slice(0, 60); }'],
	['a guard in another function', 'const last = () => title.charCodeAt(59); const short = () => title.slice(0, MAX_TITLE);'],
	['shared correction', 'function labels() { let cut = 0; for (const title of titles) { if (title.charCodeAt(59) >> 10 === 54) cut ||= 1; if (title.charCodeAt(59) === 32) cut = 1; rows.push(title.slice(0, 60 - cut)); } }'],
	['nonzero initial correction', 'function short() { let cut = 1; if (title.charCodeAt(59) >> 10 === 54) cut |= 1; return title.slice(0, 60 - cut); }'],
	['computed helper reference', 'function short() { let cut = 0; const trim = () => { if (title.charCodeAt(59) >> 10 === 54) cut++; }; trim(); obj[trim]; return title.slice(0, 60 - cut); }']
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
	'function short() { const end = title.charCodeAt(59) >> 10 === 54 ? 59 : 60; return title.slice(0, end); }',
	'function short() { let end = 97 - words.length; if (title.charCodeAt(end - 1) >> 10 === 54) end -= 1; return title.slice(0, end); }',
	'function short() { return title.slice(0, 60 - (title.charCodeAt(59) >> 10 === 54 ? 1 : 0)); }',
	'function short() { const split = title.charCodeAt(MAX_TITLE - 1) >> 10 === 54; return split ? title.slice(0, MAX_TITLE - 1) : title.slice(0, MAX_TITLE); }',
	'const short = title.charCodeAt(60 - 1) >> 10 === 54 ? title.slice(0, 59) : title.slice(0, 60);',
	'const short = title.charCodeAt(98 - words.length - 1) >> 10 === 54 ? "" : title.slice(0, 98 - words.length);',
	'const short = title.slice(0, 98 - words.length - (title.charCodeAt(97 - words.length) >> 10 === 54 ? 1 : 0));',
	'function short() { let cut = 0; if (title.charCodeAt(59) >> 10 === 54) cut = 1; return title.slice(0, 60 - cut); }',
	'function short() { let cut = 0; if (title.charCodeAt(59) >> 10 === 54) cut++; return title.slice(0, 60 - cut); }',
	'function short() { let cut = 0; if (title.charCodeAt(59) >> 10 === 54) cut += 1; return title.slice(0, 60 - cut); }',
	'function short() { let cut = 0; for (const word of words) if (title.charCodeAt(59) >> 10 === 54) cut = 1; return title.slice(0, 60 - cut); }',
	'function short() { let cut = 0, left = words.length; while (left--) if (title.charCodeAt(59) >> 10 === 54) cut = 1; return title.slice(0, 60 - cut); }',
	'function short() { let cut = 0; words.forEach(() => { if (title.charCodeAt(59) >> 10 === 54) cut = 1; }); return title.slice(0, 60 - cut); }',
	'function short() { let cut = 0; for (const word of words) if (title.charCodeAt(59) >> 10 === 54) cut ||= 1; return title.slice(0, 60 - cut); }',
	'function short() { let cut = 0; (() => { if (title.charCodeAt(59) >> 10 === 54) cut++; })(); return title.slice(0, 60 - cut); }',
	'function short() { const all = []; for (const title of titles) { let cut = 0; if (title.charCodeAt(59) >> 10 === 54) cut++; all.push(title.slice(0, 60 - cut)); } return all; }',
	'function short() { return titles.map((title) => { let cut = 0; if (title.charCodeAt(59) >> 10 === 54) cut += 1; return title.slice(0, 60 - cut); }); }',
	'function short() { let cut = 0; const fix = () => { if (title.charCodeAt(59) >> 10 === 54) cut++; }; fix(); return title.slice(0, 60 - cut); }',
	'function short() { let cut = 0; const fix = function again() { if (title.charCodeAt(59) >> 10 === 54) cut++; }; fix(); return title.slice(0, 60 - cut); }',
	'function short() { let cut = 0; const fix = function again() { if (title.charCodeAt(59) >> 10 === 54) cut += 1; }; fix(); return title.slice(0, 60 - cut); }',
	'function short() { let cut = 0; for (const word of words) if (title.charCodeAt(59) >> 10 === 54) cut |= 1; return title.slice(0, 60 - cut); }',
	'function short() { let cut = 0; const fix = function fix() { if (title.charCodeAt(59) >> 10 === 54) cut++; }; fix(); return title.slice(0, 60 - cut); }',
	'function short() { let cut = 0; class Entry { static adjust = title.charCodeAt(59) >> 10 === 54 ? cut++ : 0; } for (const word of words) new Entry(); return title.slice(0, 60 - cut); }',
	'function short() { let cut = 0; const fix = function fix() { if (title.charCodeAt(59) >> 10 === 54) cut += 1; }; fix(); return title.slice(0, 60 - cut); }',
	'function short() { let cut = 0; class Entry { static adjust = title.charCodeAt(59) >> 10 === 54 ? cut += 1 : 0; } for (const word of words) new Entry(); return title.slice(0, 60 - cut); }',
	'function short() { let cut; if (title.charCodeAt(59) >> 10 === 54) cut = 1; else cut = 0; return title.slice(0, 60 - cut); }',
	'function short() { let cut = 0; function fix() { if (title.charCodeAt(59) >> 10 === 54) cut++; } fix(); return title.slice(0, 60 - cut); }',
	'function short() { let cut = 0; (function fix() { if (title.charCodeAt(59) >> 10 === 54) cut++; })(); return title.slice(0, 60 - cut); }',
	'function short() { let cut = 0; for (const word of words) { if (title.charCodeAt(59) >> 10 === 54) cut++; break; } return title.slice(0, 60 - cut); }',
	'function short() { let cut = 0; for (const word of words) if (title.charCodeAt(59) >> 10 === 54) { cut++; break; } return title.slice(0, 60 - cut); }',
	'function short() { let cut = 0; do { if (title.charCodeAt(59) >> 10 === 54) cut++; } while (false); return title.slice(0, 60 - cut); }',
	'function short() { const padding = words.length; return title.charCodeAt(97 - padding) >> 10 === 54 ? "" : title.slice(0, 98 - padding); }',
	'function short() { const cut = title.charCodeAt(59) >> 10 === 54 ? 1 : 0; return title.slice(0, 60 - cut); }',
	'function short() { const last = title.charCodeAt(59), split = last >= 0xd800 && last <= 0xdbff; return title.slice(0, 60 - Number(split)); }',
	'function short() { const padding = words.length, split = title.charCodeAt(97 - padding) >> 10 === 54; return title.slice(0, 98 - padding - (split ? 1 : 0)); }',
	'const short = title.charCodeAt(60) >> 10 === 55 ? title.slice(0, 59) : title.slice(0, 60);',
	'const short = title.codePointAt(59) > 0xffff ? title.slice(0, 59) : title.slice(0, 60);',
	'function clean() { let cut = 0; const trim = () => { if (title.trim().charCodeAt(59) >> 10 === 54) cut++; }; trim(); return title.trim().slice(0, 60 - cut); }'
])('leaves %s alone', (right) => expect(does(right)).toEqual([]));
