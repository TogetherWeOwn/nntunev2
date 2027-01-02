import assert from 'node:assert/strict';
import { execFileSync } from 'node:child_process';
import { cpSync, existsSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from 'node:fs';
import { registerHooks, stripTypeScriptTypes } from 'node:module';
import { tmpdir } from 'node:os';
import { join, resolve } from 'node:path';
import { pathToFileURL } from 'node:url';
import { parseArgs } from 'node:util';
import { TRACKS, loadTrack, random } from './fixtures.mjs';
import { Host } from './host.mjs';
import { Server } from './server.mjs';

const { values: args } = parseArgs({ options: {
	candidate: { type: 'boolean', default: false },
	'check-seeks': { type: 'boolean', default: false },
	'check-speed': { type: 'boolean', default: false },
	cache: { type: 'string', default: join(tmpdir(), 'nntune-experiment-2') },
	seeks: { type: 'string', default: '40' },
	'first-byte-ms': { type: 'string', default: '120' },
	mbps: { type: 'string', default: '20' },
	'admit-ms': { type: 'string', default: '10' },
	'lead-ms': { type: 'string' },
	'listen-ms': { type: 'string', default: '10000' },
	out: { type: 'string' }
} });

const FIRST_BYTE_MS = Number(args['first-byte-ms']);
const BYTES_PER_MS = Number(args.mbps) * 125;
const EXTRA_STORAGE_READ_MS = 50;
const ARRIVES_EVERY_MS = 10;
const ADMIT_MS = Number(args['admit-ms']);
const LISTEN_MS = Number(args['listen-ms']);
const HOPS = 10;
const HOP_LISTEN_MS = 1_000;
const DRAG_MS = 1_000;
const DRAG_EVENTS = 60;

const web = resolve(import.meta.dirname, '../../apps/web');

registerHooks({
	resolve(specifier, context, next) {
		const url = specifier.startsWith('.') && specifier.endsWith('.js') ? new URL(specifier.replace(/js$/, 'ts'), context.parentURL) : null;
		return url && existsSync(url) ? { url: url.href, shortCircuit: true } : next(specifier, context);
	},
	load(url, context, next) {
		if (!url.endsWith('.ts')) return next(url, context);
		return { format: 'module', shortCircuit: true, source: stripTypeScriptTypes(readFileSync(new URL(url), 'utf8'), { mode: 'transform' }) };
	}
});

async function loadPlayer(candidate) {
	const root = candidate ? mkdtempSync(join(tmpdir(), 'nntune-experiment-2-')) : resolve(web, '../..');
	if (candidate) {
		cpSync(join(web, 'src/lib'), join(root, 'apps/web/src/lib'), { recursive: true });
		execFileSync('git', ['apply', join(import.meta.dirname, 'candidate.patch')], { cwd: root, env: { ...process.env, GIT_CEILING_DIRECTORIES: tmpdir() } });
	}
	const load = (path) => import(pathToFileURL(join(root, 'apps/web/src/lib/player', path)));
	const [{ loadEngine }, { createProtectedPlay }, { EngineAudio }] = [await load('engine/index.ts'), await load('protected/play.ts'), await load('protected/engineAudio.ts')];
	if (candidate) rmSync(root, { recursive: true });
	return { loadEngine, createProtectedPlay, EngineAudio };
}

function connect(host, server, log) {
	return (n, signal, receive, asked) => new Promise((done, refuse) => {
		const read = asked && 'atMs' in asked && args['lead-ms'] ? { ...asked, leadMs: Number(args['lead-ms']) } : asked;
		const entry = { n, sent: host.now, bytes: 0, stored: 0, kind: 'cancelled' };
		log.push(entry);
		let [size, firstAt, body] = [0, Infinity, null];
		let timer = host.after(FIRST_BYTE_MS / 2, () => {
			const answer = !read ? server.piece(n, host.now)
				: 'atMs' in read ? server.sliceAt(n, read.atMs, read.leadMs, host.now) : server.sliceFrom(n, read.from, read.length, host.now);
			entry.kind = answer.kind;
			entry.stored = answer.stored ?? 0;
			size = answer.sealed?.length ?? 0;
			const wait = FIRST_BYTE_MS / 2 + EXTRA_STORAGE_READ_MS * ((answer.reads ?? 1) - 1);
			firstAt = entry.firstAt = host.now + wait;
			const lastAt = firstAt + size / BYTES_PER_MS;
			const received = answer.sealed && receive(new Response(new ReadableStream({ start: (stream) => void (body = stream) }), { headers: { 'x-nntune-short-pieces': '1' } }));
			received?.catch(() => {});
			let sent = 0;
			const arrive = async () => {
				const until = host.now >= lastAt ? size : Math.floor((host.now - firstAt) * BYTES_PER_MS);
				if (until > sent) body.enqueue(Uint8Array.from(answer.sealed.subarray(sent, until)));
				entry.bytes = sent = until;
				if (host.now < lastAt) {
					timer = host.after(Math.min(ARRIVES_EVERY_MS, lastAt - host.now), arrive);
					return;
				}
				entry.done = host.now;
				body?.close();
				done(answer.sealed ? { kind: 'piece', bytes: await received, next: answer.next } : answer);
			};
			timer = host.after(wait, arrive);
		});
		signal.addEventListener('abort', () => {
			if (entry.done !== undefined) return;
			clearTimeout(timer);
			if (firstAt === Infinity && host.now - entry.sent > ADMIT_MS) {
				host.after(entry.sent + FIRST_BYTE_MS / 2 - host.now, () => {
					if (server.admit(host.now, server.cancelledCostMs(read, n))) entry.kind = 'budget';
				});
			}
			entry.bytes = Math.min(size, Math.max(0, Math.floor((host.now - firstAt) * BYTES_PER_MS)));
			entry.done = host.now;
			body?.error(signal.reason);
			refuse(signal.reason);
		});
	});
}

const flat = (parts) => {
	const out = new Float32Array(parts.length * 128);
	parts.forEach((part, i) => out.set(part, i * 128));
	return out;
};

function hear(recording, track, targetMs) {
	const [left, right] = [flat(recording.left), flat(recording.right)];
	const target = Math.floor((targetMs * track.rate) / 1000);
	const fade = Math.ceil(track.rate * 0.006);
	const quiet = (i) => left[i] === 0 && right[i] === 0;
	const same = (i, at) => Math.abs(left[i] - track.sample(at, 0)) < 2e-7 && Math.abs(right[i] - track.sample(at, 1)) < 2e-7;
	let first = 0;
	while (first < left.length && quiet(first)) first++;
	if (first === left.length) return { shiftMs: null, gapMs: 0, wrong: 0, soundMs: null, silentMs: (left.length * 1000) / track.rate };
	const reach = Math.round(track.rate * 0.4);
	for (let shift = -reach; shift <= reach; shift++) {
		const at = target + shift;
		if (at < 0 || ![0, 1, 2, 3, 50, 500].every((k) => same(first + fade + k, at + fade + k))) continue;
		let [gap, wrong, ramp] = [0, 0, fade];
		for (let i = first, p = at; i < left.length && p < track.samples; i++) {
			if (quiet(i) && !(track.sample(p, 0) === 0 && track.sample(p, 1) === 0)) {
				gap++;
				ramp = fade;
				continue;
			}
			if (ramp > 0) ramp--;
			else if (!same(i, p)) wrong++;
			p++;
		}
		return { shiftMs: (shift * 1000) / track.rate, gapMs: (gap * 1000) / track.rate, wrong,
			soundMs: round((first * 1000) / track.rate, 3), silentMs: ((first + gap) * 1000) / track.rate };
	}
	return { shiftMs: null, gapMs: 0, wrong: left.length, soundMs: round((first * 1000) / track.rate, 3), silentMs: null };
}

function fewestBytes(track, targetMs) {
	const at = Math.floor((targetMs * track.rate) / 1000);
	const need = (ms) => {
		const end = Math.min(track.samples, at + 1 + Math.floor((ms * track.rate) / 1000));
		const last = Math.floor((end - 1) / track.block);
		return (track.offsets[last + 1] ?? track.file.length) - track.offsets[Math.floor(at / track.block)];
	};
	return { oneFrame: need(0), engineStart: need(100), engineStartPlusRoundTrip: need(100 + FIRST_BYTE_MS) };
}

const sum = (list, key) => list.reduce((total, item) => total + item[key], 0);
const mean = (list) => (list.length ? list.reduce((a, b) => a + b, 0) / list.length : 0);
const quantile = (list, q) => [...list].sort((a, b) => a - b)[Math.min(list.length - 1, Math.floor(list.length * q))];
const round = (value, digits = 0) => Number(value.toFixed(digits));

const host = new Host(join(web, 'static/player-engine'));
const { loadEngine, createProtectedPlay, EngineAudio } = await loadPlayer(args.candidate);
let plays = 0;

async function open(engine, track, speed) {
	const id = `play-${++plays}`;
	const server = new Server(track, id, engine.protocol);
	const log = [];
	const errors = [];
	const { clientPub } = await host.until(engine.begin());
	const playback = await host.until(engine.open({ trackId: 'track', playId: id, serverPub: server.agree(clientPub),
		durationMs: track.durationMs, fetchPiece: connect(host, server, log), shortPieces: !args.candidate, protocol: engine.protocol }));
	playback.addEventListener('error', (event) => errors.push(event.detail));
	if (speed !== undefined) playback.setRate(speed);
	await host.until(playback.play());
	if (speed === undefined) {
		await host.run(1000);
		log.length = 0;
	}
	return { playback, log, errors, id, close: async () => {
		playback.close();
		await host.run(20);
	} };
}

function longestSilence(heard) {
	if (heard.some((row) => row.wrong)) throw new Error('a jump played the wrong audio');
	return Math.max(...heard.map((row) => row.silentMs));
}

const receivedBy = (log, at) => sum(log.map((entry) => ({ bytes: Math.min(entry.bytes, Math.max(0, Math.floor((at - (entry.firstAt ?? Infinity)) * BYTES_PER_MS))) })), 'bytes');

async function jump(engine, track, targetMs) {
	const { playback, log, errors, close } = await open(engine, track);
	const recording = engine.context.record();
	const started = host.now;
	await host.until(playback.seek(targetMs));
	const fetched = log.map(({ bytes, stored }) => ({ bytes, stored }));
	const seekMs = round(host.now - started, 3);
	await host.run(LISTEN_MS);
	engine.context.recording = null;
	await close();
	const heard = hear(recording, track, targetMs);
	return { targetMs, seekMs, bytes: sum(fetched, 'bytes'), stored: sum(fetched, 'stored'), requests: fetched.length,
		soundBytes: heard.soundMs === null ? null : receivedBy(log, started + heard.soundMs),
		listenBytes: sum(log, 'bytes'), listenStored: sum(log, 'stored'), listenRequests: log.length,
		...heard, errors, floor: fewestBytes(track, targetMs) };
}

async function hop(engine, track, targets) {
	const { playback, log, errors, close } = await open(engine, track);
	const heard = [];
	for (const target of targets) {
		const recording = engine.context.record();
		await host.until(playback.seek(target));
		await host.run(HOP_LISTEN_MS);
		engine.context.recording = null;
		heard.push(hear(recording, track, target));
	}
	const refused = log.filter((entry) => entry.kind === 'budget').length;
	await close();
	return { bytes: sum(log, 'bytes'), stored: sum(log, 'stored'), requests: log.length, worstSilentMs: longestSilence(heard), soundless: heard.filter((row) => row.soundMs === null).length, refused, errors: errors.length };
}

async function drag(engine, track, fromMs, toMs) {
	const { playback, log, errors, id, close } = await open(engine, track);
	const audio = new EngineAudio({ isConnected: true }, 'src', createProtectedPlay(id, null, playback, () => {}), () => {});
	let recording;
	for (let i = 1; i <= DRAG_EVENTS; i++) {
		recording = engine.context.record();
		audio.currentTime = (fromMs + ((toMs - fromMs) * i) / DRAG_EVENTS) / 1000;
		await host.run(DRAG_MS / DRAG_EVENTS);
	}
	const seeked = new Promise((resolve) => audio.addEventListener('seeked', resolve, { once: true }));
	await host.until(audio.seeking ? seeked : Promise.resolve());
	const refused = log.filter((entry) => entry.kind === 'budget').length;
	const result = { requests: log.length, bytes: sum(log, 'bytes'), stored: sum(log, 'stored'), refused, errors: errors.length };
	await host.run(HOP_LISTEN_MS);
	engine.context.recording = null;
	await close();
	return { ...result, worstSilentMs: longestSilence([hear(recording, track, toMs)]) };
}

async function checkSpeed(engine, track, speed) {
	const recording = engine.context.record();
	const { playback, log, errors, close } = await open(engine, track, speed);
	await host.run(track.durationMs / speed + 2000);
	engine.context.recording = null;
	const label = `${track.name} at ${speed}x`;
	assert.equal(log.filter(({ kind }) => kind === 'budget').length, 0, `${label}: clock refusals`);
	assert.deepEqual(errors, [], `${label}: playback errors`);
	assert.equal(playback.state, 'ended', `${label}: finished within the expected time`);

	// Count silent stretches between audible blocks, ignoring startup and the tail.
	let heard = false;
	let quietBlocks = 0;
	let longestGap = 0;
	for (const [i, left] of recording.left.entries()) {
		const silent = left.every((sample) => sample === 0)
			&& recording.right[i].every((sample) => sample === 0);
		if (silent) quietBlocks++;
		else {
			if (heard) longestGap = Math.max(longestGap, quietBlocks);
			heard = true;
			quietBlocks = 0;
		}
	}
	assert.ok(heard, `${label}: audible output`);
	assert.ok(longestGap * 128 / track.rate < 0.01, `${label}: silence during playback`);
	await close();
	console.log(`${label}: completed without stalls or clock refusals`);
}

if (args['check-speed']) {
	for (const spec of TRACKS.filter(({ rate }) => rate === 44_100)) {
		const track = loadTrack(spec, args.cache);
		const engine = await host.until(loadEngine({ context: new AudioContext({ sampleRate: track.rate }) }));
		for (const speed of [1.5, 2]) await checkSpeed(engine, track, speed);
		engine.dispose();
	}
	process.exit(0);
}

const report = [];
for (const spec of TRACKS) {
	const track = loadTrack(spec, args.cache);
	const engine = await host.until(loadEngine({ context: new AudioContext({ sampleRate: track.rate }) }));
	const next = random(track.seed * 1000);
	const target = () => 1500 + Math.floor(next() * (track.durationMs - LISTEN_MS - 3000));
	const rows = [];
	for (let i = 0; i < Number(args.seeks); i++) rows.push(await jump(engine, track, target()));
	const hops = [];
	for (let i = 0; i < 5; i++) hops.push(await hop(engine, track, Array.from({ length: HOPS }, target)));
	const drags = [];
	for (let i = 0; i < 5; i++) drags.push(await drag(engine, track, target(), target()));
	engine.dispose();

	const bytes = mean(rows.map((row) => row.bytes));
	const best = (key) => round(bytes / mean(rows.map((row) => row.floor[key])), 1);
	const average = (list, key) => round(mean(list.map((row) => row[key])), 1);
	report.push({
		track: track.name, sha256: track.sha256, kbps: Math.round((track.file.length * 8) / track.durationMs),
		jumps: {
			count: rows.length, errors: rows.filter((row) => row.errors.length).length,
			wrongPosition: rows.filter((row) => row.shiftMs === null).length, wrongSamples: sum(rows, 'wrong'),
			startedLate: rows.filter((row) => row.shiftMs).length, worstShiftMs: round(Math.max(...rows.map((row) => Math.abs(row.shiftMs ?? 0))), 1),
			stuttered: rows.filter((row) => row.gapMs > 1).length, worstGapMs: round(Math.max(...rows.map((row) => row.gapMs))),
			meanBytes: round(bytes), medianBytes: quantile(rows.map((row) => row.bytes), 0.5), maxBytes: quantile(rows.map((row) => row.bytes), 1),
			meanRequests: average(rows, 'requests'), meanStoredBytes: average(rows, 'stored'),
			meanSoundBytes: average(rows, 'soundBytes'),
			medianSoundMs: round(quantile(rows.map((row) => row.soundMs), 0.5)), worstSoundMs: round(quantile(rows.map((row) => row.soundMs), 1)),
			medianSeekMs: round(quantile(rows.map((row) => row.seekMs), 0.5)), worstSeekMs: round(quantile(rows.map((row) => row.seekMs), 1)),
			listening: { listenMs: LISTEN_MS, meanBytes: average(rows, 'listenBytes'), meanStoredBytes: average(rows, 'listenStored'), meanRequests: average(rows, 'listenRequests') }
		},
		hops: { jumpsEach: HOPS, meanBytes: average(hops, 'bytes'), meanStoredBytes: average(hops, 'stored'), meanRequests: average(hops, 'requests'),
			meanRefused: average(hops, 'refused'), worstSilentMs: round(Math.max(...hops.map((row) => row.worstSilentMs))), soundless: sum(hops, 'soundless'), errors: sum(hops, 'errors') },
		drags: { eventsEach: DRAG_EVENTS, meanRequests: average(drags, 'requests'), meanBytes: average(drags, 'bytes'), meanStoredBytes: average(drags, 'stored'),
			meanRefused: average(drags, 'refused'), worstSilentMs: round(Math.max(...drags.map((row) => row.worstSilentMs))), errors: sum(drags, 'errors') },
		...(!args.candidate && { bestPossible: { oneFrame: best('oneFrame'), engineStart: best('engineStart'), engineStartPlusRoundTrip: best('engineStartPlusRoundTrip') } }),
		rows
	});
	const { rows: _, ...shown } = report.at(-1);
	console.log(JSON.stringify(shown, null, 2));
}
if (args.out) {
	const tracks = report.map(({ rows, ...summary }) => `${JSON.stringify(summary)}\n${rows.map((row) => JSON.stringify(row)).join('\n')}`);
	writeFileSync(args.out, `${tracks.join('\n')}\n`);
}

if (args['check-seeks']) {
	for (const { track, jumps, hops, drags } of report) {
		assert.equal(hops.meanRefused + drags.meanRefused, 0, `${track}: clock refusals`);
		assert.equal(jumps.stuttered + jumps.startedLate + jumps.wrongPosition + jumps.wrongSamples, 0, `${track}: inaccurate or interrupted jump`);
		assert.equal(hops.soundless + jumps.errors + hops.errors + drags.errors, 0, `${track}: missing audio or playback errors`);
	}
}
