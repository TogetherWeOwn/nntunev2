import { createECDH } from 'node:crypto';
import { readFileSync, writeFileSync } from 'node:fs';
import { Clock, countReads, installAudio, sha256, startOrigin, Stream } from './rig.mjs';
import { tracks } from './tracks.mjs';

const [workerJs, mediaDir, out] = process.argv.slice(2);
const NETWORK_MS = 200;

for (const [name, track] of Object.entries(tracks)) {
	track.dir = `${mediaDir}/${name}`;
	track.custody = JSON.parse(readFileSync(`${track.dir}/custody.json`));
}

const clock = new Clock();
installAudio(clock);
const origin = await startOrigin(Object.values(tracks));
const { EngineClient } = await import('../../apps/web/src/lib/player/engine/engineClient.ts');
clock.install();
for (const level of ['log', 'info', 'warn']) console[level] = () => {}; // The Worker's request log.
let plays = 0;

async function listen(stream, track, { lost = () => false, isolateFor = () => 0 } = {}) {
	const playId = `private_${String(++plays).padStart(22, '0')}`;
	const context = new AudioContext(track.rate, track);
	const engine = await EngineClient.load({ context, assetBase: `${origin.url}/player-engine/` });
	const play = await stream.open(track, { user: `member-${plays}`, playId, ...await engine.begin() });
	const pieces = new Map(), tries = new Map(), refused = {};
	const fetchPiece = async n => {
		const attempt = (tries.get(n) ?? 0) + 1;
		tries.set(n, attempt);
		origin.serving = { n, attempt };
		const { status, headers, bytes } = await clock.request(stream.piece(play, n, isolateFor(n)));
		await new Promise(resolve => setTimeout(resolve, NETWORK_MS));
		if (status !== 200) refused[status] = (refused[status] ?? 0) + 1;
		if (status === 429) return { kind: 'budget', retryAfterSeconds: Number(headers.get('retry-after')) };
		if (status === 404) return { kind: 'not_found' };
		if (status !== 200) throw new Error(`piece answered ${status}`);
		if (lost(n, attempt)) throw new TypeError('connection lost');
		pieces.set(n, stream.unseal(play, n, bytes));
		return { kind: 'piece', bytes };
	};
	let failure, playback, stalls = 0, state = 'opening';
	engine.open({ trackId: play.track, playId, serverPub: play.serverPub, durationMs: track.durationMs, fetchPiece })
		.then(async opened => {
			playback = opened;
			playback.addEventListener('state', ({ detail }) => {
				if (state === 'playing' && detail === 'buffering') stalls++;
				state = detail;
			});
			await playback.play();
		})
		.catch(error => { failure = error.code ?? String(error); });
	return {
		done: () => failure || state === 'ended' || state === 'error',
		result() {
			engine.dispose();
			void context.close();
			const audio = Buffer.concat([...pieces.keys()].sort((a, b) => a - b).map(n => pieces.get(n)));
			return {
				pieces: pieces.size, asked: [...tries.values()].reduce((sum, n) => sum + n, 0), refused, stalls, state: failure ?? state,
				sameBytes: audio.equals(track.file), bytesSha: sha256(audio), wrongSamples: context.wrong,
				unplayedSamples: track.samples.length / 2 - context.played, soundSha: context.heard.digest('hex'),
			};
		},
	};
}

async function play(names, { fault, vars, isolates = 1, ...options } = {}) {
	const stream = new Stream(workerJs, origin, vars);
	for (let i = 1; i < isolates; i++) stream.addIsolate();
	origin.reads = [];
	origin.fault = fault ?? (() => undefined);
	const listeners = [];
	for (const name of names) listeners.push(await listen(stream, tracks[name], options));
	await clock.until(() => listeners.every(({ done }) => done()), 1_000_000);
	return { reads: countReads(origin.reads), plays: listeners.map(({ result }) => result()) };
}

async function crowd(size) {
	const stream = new Stream(workerJs, origin), track = tracks.short, open = [];
	origin.reads = [];
	origin.fault = () => undefined;
	const clientPub = createECDH('prime256v1').generateKeys('hex');
	for (let i = 0; i < size; i++) open.push(await stream.open(track, { user: `crowd-${i}`, playId: `private_crowd${String(i).padStart(17, '0')}`, clientPub }));
	const heard = open.map(() => []);
	for (let n = 0; n < 3; n++) {
		for (const [i, listener] of open.entries()) {
			origin.serving = { listener: i };
			heard[i].push(stream.unseal(listener, n, (await stream.piece(listener, n)).bytes));
		}
	}
	return { reads: countReads(origin.reads), plays: [{ pieces: size * 3, asked: size * 3, sameBytes: heard.every(parts => Buffer.concat(parts).equals(track.file)) }] };
}

const media = (n, answer, attempts = 1) => read => read.kind === 'media' && read.n === n && read.attempt <= attempts ? answer : undefined;
const cases = {
	uninterrupted: {
		'short, 25 s': () => play(['short']),
		'quiet, 240 s': () => play(['quiet']),
		'usual, 240 s': () => play(['usual']),
		'CD, 240 s': () => play(['cd']),
		'24-bit 96 kHz, 120 s': () => play(['hires']),
		'usual, 600 s': () => play(['long']),
		'usual, early page read on': () => play(['usual'], { vars: { PRIVATE_PLAYBACK_PIPELINED_FIRST_BYTE: 'true' } }),
		'two listeners at once': () => play(['usual', 'quiet']),
		'64 listeners taking turns': () => crowd(64),
	},
	retry: {
		'storage down twice': () => play(['usual'], { fault: media(3, 'unavailable', 2) }),
		'transfer cut halfway': () => play(['usual'], { fault: media(5, 'cut') }),
		'damaged first chunk': () => play(['usual'], { fault: media(7, { corruptAt: 100 }) }),
		'damaged last chunk': () => play(['usual'], { fault: media(9, { corruptAt: -100 }) }),
		'piece lost on its way out': () => play(['usual'], { lost: (n, attempt) => n === 11 && attempt === 1 }),
	},
	limit: {
		'moved once to another isolate': () => play(['usual'], { isolates: 2, isolateFor: n => Number(n >= 12) }),
		'other isolate for every piece': () => play(['usual'], { isolates: 2, isolateFor: n => n % 2 }),
		'65 listeners taking turns': () => crowd(65),
	},
};

const results = {};
for (const [group, runs] of Object.entries(cases)) {
	results[group] = {};
	for (const [name, run] of Object.entries(runs)) {
		if (!name.includes(process.env.EXPERIMENT_CASE ?? '')) continue;
		const result = results[group][name] = await run();
		process.stdout.write(`${group}, ${name}: ${result.reads.repeats} repeated reads, same bytes ${result.plays.every(({ sameBytes }) => sameBytes)}\n`);
	}
}
writeFileSync(out, `${JSON.stringify(results, null, '\t')}\n`);
origin.close();
process.exit(0);
