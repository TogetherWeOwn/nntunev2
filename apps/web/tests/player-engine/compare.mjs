// Old path (plain <audio> src, as NativeAudio.svelte plays) against the protected engine: start latency and CPU.
// Run: cd apps/web && node tests/player-engine/compare.mjs [all|latency|cpu|process]  (env: N_LATENCY=15 N_CPU=5 BROWSER=chromium|firefox OUT=file.json)
// Needs ffmpeg and Playwright browsers; fixtures, the engine bundle and a Range-capable server (RTT and bandwidth shaping) live in a private temp dir and a local port.
import { spawnSync } from 'node:child_process';
import { createServer } from 'node:http';
import { mkdtempSync, readFileSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir, loadavg, cpus } from 'node:os';
import { extname, join, normalize } from 'node:path';
import { fileURLToPath } from 'node:url';
import { chromium, firefox } from '@playwright/test';
import { build } from 'vite';
import { Sealer, pieceSource } from './support.mjs';

const here = fileURLToPath(new URL('.', import.meta.url));
const appRoot = join(here, '..', '..');
const staticRoot = join(appRoot, 'static');
const port = Number(process.env.COMPARE_PORT ?? 4186);
const base = `http://127.0.0.1:${port}`;
const mode = process.argv[2] ?? 'all';
const N_LATENCY = Number(process.env.N_LATENCY ?? 15);
const N_CPU = Number(process.env.N_CPU ?? 5);
const kbps = Number(process.env.BANDWIDTH_KBPS ?? 0);
// The player's own contexts use 'playback' (audioGraph.ts, engineClient.ts); its 23 ms render callback also sets this probe's resolution, so LATENCY_HINT=0 repeats with 2.9 ms.
const HINT = Number.isNaN(Number(process.env.LATENCY_HINT ?? 'playback')) ? (process.env.LATENCY_HINT ?? 'playback') : Number(process.env.LATENCY_HINT);
const browserName = process.env.BROWSER ?? 'chromium';
const RTTS = (process.env.RTTS ?? '0,100,300').split(',').map(Number);
const ALL_FORMATS = { cd: [44_100, 16], hires: [96_000, 24] };
const FORMATS = Object.fromEntries(Object.entries(ALL_FORMATS).filter(([name]) => (process.env.FMTS ?? 'cd,hires').split(',').includes(name)));
const DURATION_MS = 60_000;
const launchArgs = browserName === 'chromium' ? ['--autoplay-policy=no-user-gesture-required'] : [];
const launch = () => (browserName === 'firefox' ? firefox : chromium).launch({ args: launchArgs, firefoxUserPrefs: { 'media.autoplay.default': 0, 'media.autoplay.blocking_policy': 0 } });

const dir = mkdtempSync(join(tmpdir(), 'nntune-engine-compare-'));
const manifest = JSON.parse(readFileSync(join(staticRoot, 'player-engine/manifest.json'), 'utf8'));

// ---- fixtures: the same pink-noise-over-two-tones source run-bench.mjs uses ----
for (const [name, [rate, bits]] of Object.entries(FORMATS)) {
	const source = `anoisesrc=color=pink:amplitude=0.25:sample_rate=${rate}:duration=60[n];sine=frequency=440:sample_rate=${rate}:duration=60[a];sine=frequency=1320:sample_rate=${rate}:duration=60[b];[n][a][b]amix=inputs=3:normalize=0,aformat=channel_layouts=stereo`;
	const format = bits === 24 ? ['-sample_fmt', 's32', '-bits_per_raw_sample', '24'] : ['-sample_fmt', 's16'];
	const made = spawnSync('ffmpeg', ['-v', 'error', '-y', '-filter_complex', source, '-c:a', 'flac', ...format, join(dir, `${name}.flac`)], { stdio: 'inherit' });
	if (made.status !== 0) throw new Error('ffmpeg failed');
}
const files = Object.fromEntries(Object.keys(FORMATS).map((name) => [name, new Uint8Array(readFileSync(join(dir, `${name}.flac`)))]));
const workletText = readFileSync(join(staticRoot, 'player-engine', manifest.worklet), 'utf8');
writeFileSync(join(dir, 'glue.mjs'), `${workletText.slice(0, workletText.indexOf('const STATE ='))}\nexport { initSync, Engine };\n`);
await build({
	root: appRoot,
	configFile: false,
	logLevel: 'warn',
	build: { lib: { entry: 'src/lib/player/engine/index.ts', formats: ['es'], fileName: () => 'engine.mjs' }, outDir: dir, emptyOutDir: false, minify: false }
});

// ---- the page-side code: plain functions, served as one module ----
const OBSERVER = `
class Observer extends AudioWorkletProcessor {
	constructor() { super(); this.first = -1; this.quanta = 0; this.silentAfter = 0; this.sumsq = 0; this.frames = 0; this.peak = 0;
		this.port.onmessage = () => this.port.postMessage({ type: 'stats', quanta: this.quanta, first: this.first, silentAfter: this.silentAfter, rms: Math.sqrt(this.sumsq / Math.max(1, this.frames)), peak: this.peak }); }
	process(inputs) {
		const channels = inputs[0] ?? [];
		let peak = 0;
		for (const c of channels) for (let i = 0; i < c.length; i++) { const v = Math.abs(c[i]); if (v > peak) peak = v; }
		this.quanta++;
		if (this.first < 0 && peak > 1e-3) { this.first = currentFrame; this.port.postMessage({ type: 'first' }); }
		if (this.first >= 0) {
			if (peak <= 1e-3) this.silentAfter++;
			if (peak > this.peak) this.peak = peak;
			for (const c of channels) for (let i = 0; i < c.length; i++) this.sumsq += c[i] * c[i];
			this.frames += (channels[0]?.length ?? 0) * channels.length;
		}
		return true;
	}
}
registerProcessor('compare-observer', Observer);`;

const sleep = (ms) => new Promise((r) => setTimeout(r, ms));

async function observe(ctx) {
	const url = URL.createObjectURL(new Blob([window.OBSERVER], { type: 'text/javascript' }));
	await ctx.audioWorklet.addModule(url);
	const node = new AudioWorkletNode(ctx, 'compare-observer', { numberOfInputs: 1, numberOfOutputs: 1, outputChannelCount: [2] });
	let pending;
	const first = new Promise((resolve) => {
		node.port.onmessage = (e) => (e.data.type === 'first' ? resolve(performance.now()) : pending?.(e.data));
	});
	node.connect(ctx.destination);
	return { node, first, stats: () => new Promise((resolve) => { pending = resolve; node.port.postMessage('stats'); }) };
}

function withTimeout(promise, ms, what) {
	return Promise.race([promise, new Promise((_, reject) => setTimeout(() => reject(new Error(`timeout: ${what}`)), ms))]);
}

function epoch(t) {
	return performance.timeOrigin + t;
}

async function contextInfo(ctx) {
	return { sampleRate: ctx.sampleRate, baseLatencyMs: ctx.baseLatency * 1000, outputLatencyMs: (ctx.outputLatency ?? 0) * 1000, state: ctx.state };
}

async function latencyOld({ run, track, rtt, preloaded, hint }) {
	const ctx = new AudioContext({ latencyHint: hint });
	await ctx.resume();
	const obs = await observe(ctx);
	const audio = new Audio();
	audio.preload = 'auto';
	const at = {};
	for (const type of ['loadedmetadata', 'canplay', 'playing']) audio.addEventListener(type, () => (at[type] ??= performance.now()));
	ctx.createMediaElementSource(audio).connect(obs.node);
	const url = `/track/${track}?run=${run}&rtt=${rtt}`;
	if (preloaded) {
		audio.src = url;
		await withTimeout(new Promise((r) => (audio.readyState >= 3 ? r() : audio.addEventListener('canplay', () => r(), { once: true }))), 20000, 'canplay');
		await new Promise((r) => setTimeout(r, 300));
	}
	const t0 = performance.now();
	if (!preloaded) audio.src = url;
	const played = audio.play();
	const audibleAt = await withTimeout(obs.first, 20000, 'first audible');
	await played;
	const out = { audibleMs: audibleAt - t0, audibleEpoch: epoch(audibleAt), playResolveMs: performance.now() - t0, eventsMs: Object.fromEntries(Object.entries(at).map(([k, v]) => [k, v - t0])), info: await contextInfo(ctx) };
	audio.pause();
	await ctx.close();
	return out;
}

async function latencyEngine({ run, track, rtt, preloaded, hint }) {
	const mod = await import('/engine.mjs');
	const ctx = new AudioContext({ latencyHint: hint });
	await ctx.resume();
	const l0 = performance.now();
	const engine = await mod.loadEngine({ context: ctx });
	const loadMs = performance.now() - l0;
	const obs = await observe(ctx);
	engine.output.connect(obs.node);
	const { clientPub } = await engine.begin();
	const meta = await (await fetch(`/begin/${run}`, { method: 'POST', body: JSON.stringify({ clientPub, track, rtt, play: `play-${run}` }) })).json();
	const fetchPiece = async (n, signal) => {
		const r = await fetch(`/piece/${run}/${n}`, { signal, cache: 'no-store' });
		if (r.status === 404) return { kind: 'not_found' };
		if (!r.ok) throw new Error(`piece ${n}: ${r.status}`);
		return { kind: 'piece', bytes: await r.arrayBuffer() };
	};
	const args = { trackId: 'track-1', playId: `play-${run}`, serverPub: meta.serverPub, durationMs: meta.durationMs, fetchPiece, protocol: meta.protocol };
	let playback;
	let openMs = 0;
	let t0;
	if (preloaded) {
		playback = await engine.open(args);
		await new Promise((r) => setTimeout(r, 300));
		t0 = performance.now();
	} else {
		t0 = performance.now();
		playback = await engine.open(args);
		openMs = performance.now() - t0;
	}
	const tPlay = performance.now();
	const playing = playback.play();
	const audibleAt = await withTimeout(obs.first, 20000, 'first audible');
	await playing;
	const out = { audibleMs: audibleAt - t0, audibleEpoch: epoch(audibleAt), playResolveMs: performance.now() - t0, openMs, playCallToAudibleMs: audibleAt - tPlay, loadMs, info: await contextInfo(ctx) };
	playback.close();
	engine.dispose();
	return out;
}

// CPU runs: prep builds the graph, start() plays the whole track and resolves at the end.
async function prepCpu({ kind, run, track, rtt }) {
	const cmp = (window.__cmp = { kind, events: [] });
	if (kind === 'idle-blank') return { ok: true };
	if (kind === 'idle-context') {
		const ctx = new AudioContext({ latencyHint: 'playback' });
		await ctx.resume();
		cmp.start = async () => {
			await new Promise((r) => setTimeout(r, 60000));
			return { audioSeconds: 0, events: [] };
		};
		return { ok: true };
	}
	if (kind === 'old-plain' || kind === 'old-webaudio') {
		let ctx;
		if (kind === 'old-webaudio') {
			ctx = new AudioContext({ latencyHint: 'playback' });
			await ctx.resume();
		}
		const audio = new Audio();
		if (ctx) ctx.createMediaElementSource(audio).connect(ctx.destination);
		for (const type of ['waiting', 'stalled', 'error']) audio.addEventListener(type, () => cmp.events.push(type));
		cmp.start = async () => {
			const ended = new Promise((r) => audio.addEventListener('ended', r, { once: true }));
			audio.src = `/track/${track}?run=${run}&rtt=${rtt}`;
			await audio.play();
			await withTimeout(ended, 120000, 'ended');
			return { audioSeconds: audio.currentTime, events: cmp.events, ctx: ctx ? await contextInfo(ctx) : null };
		};
		return { ok: true };
	}
	const mod = await import('/engine.mjs');
	const ctx = new AudioContext({ latencyHint: 'playback' });
	await ctx.resume();
	const engine = await mod.loadEngine({ context: ctx });
	engine.output.connect(ctx.destination);
	const fetchPiece = async (n, signal) => {
		const r = await fetch(`/piece/${run}/${n}`, { signal, cache: 'no-store' });
		if (r.status === 404) return { kind: 'not_found' };
		if (!r.ok) throw new Error(`piece ${n}: ${r.status}`);
		return { kind: 'piece', bytes: await r.arrayBuffer() };
	};
	const openIt = async () => {
		const { clientPub } = await engine.begin();
		const meta = await (await fetch(`/begin/${run}`, { method: 'POST', body: JSON.stringify({ clientPub, track, rtt, play: `play-${run}` }) })).json();
		return engine.open({ trackId: 'track-1', playId: `play-${run}`, serverPub: meta.serverPub, durationMs: meta.durationMs, fetchPiece, protocol: meta.protocol });
	};
	if (kind === 'idle-engine') {
		cmp.start = async () => {
			const playback = await openIt();
			await new Promise((r) => setTimeout(r, 60000));
			playback.close();
			return { audioSeconds: 0, events: [] };
		};
		return { ok: true };
	}
	cmp.start = async () => {
		const playback = await openIt();
		for (const type of ['error']) playback.addEventListener(type, (e) => cmp.events.push(`${type}:${e.detail}`));
		playback.addEventListener('state', (e) => cmp.events.push(`state:${e.detail}`));
		const ended = new Promise((r) => playback.addEventListener('ended', r, { once: true }));
		await playback.play();
		await withTimeout(ended, 120000, 'ended');
		return { audioSeconds: playback.positionMs() / 1000, events: cmp.events, ctx: await contextInfo(ctx) };
	};
	return { ok: true };
}

// One instrumented 60 s play per path: is the output real and gap-free.
async function verify({ kind, run, track, rtt }) {
	const ctx = new AudioContext({ latencyHint: 'playback' });
	await ctx.resume();
	const obs = await observe(ctx);
	let ended;
	let audioSeconds;
	if (kind === 'old-webaudio') {
		const audio = new Audio();
		ctx.createMediaElementSource(audio).connect(obs.node);
		ended = new Promise((r) => audio.addEventListener('ended', r, { once: true }));
		audio.src = `/track/${track}?run=${run}&rtt=${rtt}`;
		await audio.play();
		await withTimeout(ended, 120000, 'ended');
		audioSeconds = audio.currentTime;
	} else {
		const mod = await import('/engine.mjs');
		const engine = await mod.loadEngine({ context: ctx });
		engine.output.connect(obs.node);
		const { clientPub } = await engine.begin();
		const meta = await (await fetch(`/begin/${run}`, { method: 'POST', body: JSON.stringify({ clientPub, track, rtt, play: `play-${run}` }) })).json();
		const fetchPiece = async (n, signal) => {
			const r = await fetch(`/piece/${run}/${n}`, { signal, cache: 'no-store' });
			return r.status === 404 ? { kind: 'not_found' } : { kind: 'piece', bytes: await r.arrayBuffer() };
		};
		const playback = await engine.open({ trackId: 'track-1', playId: `play-${run}`, serverPub: meta.serverPub, durationMs: meta.durationMs, fetchPiece, protocol: meta.protocol });
		ended = new Promise((r) => playback.addEventListener('ended', r, { once: true }));
		await playback.play();
		await withTimeout(ended, 120000, 'ended');
		audioSeconds = playback.positionMs() / 1000;
	}
	const stats = await obs.stats();
	return {
		audioSeconds,
		observedSeconds: ((stats.quanta - stats.first / 128) * 128) / ctx.sampleRate,
		silentAfterFirstQuanta: stats.silentAfter,
		silentMsAfterFirst: (stats.silentAfter * 128 * 1000) / ctx.sampleRate,
		rms: stats.rms,
		peak: stats.peak,
		info: await contextInfo(ctx)
	};
}

const pageModule = [observe, withTimeout, epoch, contextInfo, latencyOld, latencyEngine, prepCpu, verify].map((f) => `export ${f.toString()}`).join('\n');

// ---- the server: Range like the relay, an RTT before each response, optional bandwidth cap ----
const logs = new Map();
const logFor = (run) => logs.get(run) ?? logs.set(run, { requests: [] }).get(run);
const sources = new Map();
const types = { '.js': 'text/javascript', '.mjs': 'text/javascript', '.wasm': 'application/wasm', '.json': 'application/json', '.html': 'text/html' };

async function sendBody(res, body, entry) {
	const chunk = 64 * 1024;
	for (let at = 0; at < body.length; at += chunk) {
		if (res.destroyed) return;
		const part = body.subarray(at, Math.min(body.length, at + chunk));
		if (!res.write(part)) {
			await new Promise((resolve) => {
				const done = () => {
					res.off('drain', done);
					res.off('close', done);
					resolve();
				};
				res.on('drain', done);
				res.on('close', done);
			});
		}
		entry.sent += part.length;
		entry.chunks.push([Date.now(), entry.sent]);
		if (kbps > 0) await sleep((part.length * 8) / kbps);
	}
	res.end();
}

function rangeOf(header, size) {
	const m = /^bytes=(\d*)-(\d*)$/.exec(header ?? '');
	if (!m || (m[1] === '' && m[2] === '')) return null;
	if (m[1] === '') return { start: Math.max(0, size - Number(m[2])), end: size - 1 };
	return { start: Number(m[1]), end: Math.min(size - 1, m[2] === '' ? size - 1 : Number(m[2])) };
}

const server = createServer(async (req, res) => {
	const url = new URL(req.url, base);
	const path = url.pathname;
	const run = url.searchParams.get('run') ?? path.split('/')[2];
	const rtt = Number(url.searchParams.get('rtt') ?? 0);
	try {
		if (path.startsWith('/track/')) {
			const file = files[path.slice('/track/'.length)];
			if (!file) return void res.writeHead(404).end();
			const entry = { path, range: req.headers.range ?? null, startedAt: Date.now(), status: 200, sent: 0, chunks: [] };
			logFor(run).requests.push(entry);
			await sleep(rtt);
			const range = rangeOf(req.headers.range, file.length);
			const slice = range ? file.subarray(range.start, range.end + 1) : file;
			entry.status = range ? 206 : 200;
			res.writeHead(entry.status, {
				'content-type': 'audio/flac',
				'accept-ranges': 'bytes',
				'content-length': slice.length,
				'cache-control': 'no-store',
				...(range ? { 'content-range': `bytes ${range.start}-${range.end}/${file.length}` } : {})
			});
			return void (await sendBody(res, slice, entry));
		}
		if (path.startsWith('/begin/') && req.method === 'POST') {
			let text = '';
			for await (const part of req) text += part;
			const { clientPub, track, rtt: delay, play } = JSON.parse(text);
			const sealer = await Sealer.create({ clientPub, play, track: 'track-1', label: `nntune-piece-v${manifest.protocol}`, version: manifest.protocol });
			sources.set(run, pieceSource({ sealer, file: files[track], durationMs: DURATION_MS, delayMs: delay }));
			res.writeHead(200, { 'content-type': 'application/json' });
			return void res.end(JSON.stringify({ serverPub: sealer.serverPubHex, durationMs: DURATION_MS, protocol: manifest.protocol, pieces: sources.get(run).count }));
		}
		if (path.startsWith('/piece/')) {
			const entry = { path, range: null, startedAt: Date.now(), status: 200, sent: 0, chunks: [] };
			logFor(run).requests.push(entry);
			const got = await sources.get(run).fetchPiece(Number(path.split('/')[3]), new AbortController().signal);
			if (got.kind !== 'piece') {
				entry.status = 404;
				return void res.writeHead(404).end();
			}
			res.writeHead(200, { 'content-type': 'application/octet-stream', 'content-length': got.bytes.byteLength, 'cache-control': 'no-store' });
			return void (await sendBody(res, new Uint8Array(got.bytes), entry));
		}
		if (path.startsWith('/log/')) {
			res.writeHead(200, { 'content-type': 'application/json' });
			const out = JSON.stringify(logs.get(run) ?? { requests: [] });
			logs.delete(run);
			sources.delete(run);
			return void res.end(out);
		}
		let file;
		if (path === '/') file = null;
		else if (path === '/compare-page.mjs') file = null;
		else if (path === '/engine.mjs') file = join(dir, 'engine.mjs');
		else if (path === '/support.mjs') file = join(here, 'support.mjs');
		else if (path === '/bench.mjs') file = join(here, 'bench.mjs');
		else if (path.startsWith('/player-engine/') && !normalize(path).includes('..')) file = join(staticRoot, path);
		else if (path.startsWith('/bench/') && !normalize(path).includes('..')) file = join(dir, path.slice('/bench/'.length));
		else return void res.writeHead(404).end();
		const headers = { 'content-type': types[extname(path)] ?? 'text/html', 'cache-control': 'no-store' };
		res.writeHead(200, headers);
		if (path === '/') return void res.end('<!doctype html><title>compare</title><body>');
		if (path === '/compare-page.mjs') return void res.end(`const OBSERVER_SRC = ${JSON.stringify(OBSERVER)};\nwindow.OBSERVER = OBSERVER_SRC;\n${pageModule}`);
		res.end(readFileSync(file));
	} catch (error) {
		if (!res.headersSent) res.writeHead(500);
		res.end(String(error));
	}
});
await new Promise((r) => server.listen(port, '127.0.0.1', r));

// ---- statistics ----
const sorted = (xs) => [...xs].sort((a, b) => a - b);
const quantile = (xs, q) => sorted(xs)[Math.max(0, Math.ceil(xs.length * q) - 1)];
const median = (xs) => {
	const s = sorted(xs);
	return s.length % 2 ? s[(s.length - 1) / 2] : (s[s.length / 2 - 1] + s[s.length / 2]) / 2;
};
const fmt = (x, d = 1) => (x === undefined || Number.isNaN(x) ? 'n/a' : x.toFixed(d));
const row = (cells) => `| ${cells.join(' | ')} |`;

let browserVersion = '';
const results = { env: {}, latency: [], cpu: [], verify: [], process: [] };
const callPage = (page, fn, args) => page.evaluate(({ fn, args }) => import('/compare-page.mjs').then((m) => m[fn](args)), { fn, args });
let runCounter = 0;
const nextRun = (label) => `${label}-${++runCounter}`;

async function latencyOnce(browser, { path, preloaded, fmtName, rtt }) {
	const run = nextRun(`${path}-${fmtName}`);
	const context = await browser.newContext();
	try {
		const page = await context.newPage();
		await page.goto(`${base}/`);
		const out = await callPage(page, path === 'old' ? 'latencyOld' : 'latencyEngine', { run, track: fmtName, rtt, preloaded, hint: HINT });
		const log = await (await fetch(`${base}/log/${run}`)).json();
		const before = log.requests.map((r) => ({ range: r.range, status: r.status, bytesBeforeAudible: r.chunks.filter(([t]) => t <= out.audibleEpoch).at(-1)?.[1] ?? 0, firstRequestMs: r.startedAt - out.audibleEpoch }));
		return { ...out, requests: log.requests.length, requestList: before };
	} finally {
		await context.close();
	}
}

async function runLatency() {
	const browser = await launch();
	browserVersion = browser.version();
	const conditions = [];
	for (const fmtName of Object.keys(FORMATS)) for (const rtt of RTTS) for (const preloaded of [false, true]) for (const path of ['old', 'engine']) conditions.push({ path, preloaded, fmtName, rtt });
	// Warm-up: one of each, discarded, so the first run does not pay for the browser's lazy start.
	for (const path of ['old', 'engine']) await latencyOnce(browser, { path, preloaded: false, fmtName: 'cd', rtt: 0 }).catch(() => {});
	const total = conditions.length * N_LATENCY;
	let done = 0;
	for (let i = 0; i < N_LATENCY; i++) {
		// Rotate the order every iteration so neither side always runs right after the other.
		const order = conditions.map((_, k) => conditions[(k + i * 7) % conditions.length]);
		for (const c of order) {
			try {
				results.latency.push({ ...c, i, ...(await latencyOnce(browser, c)) });
			} catch (error) {
				results.latency.push({ ...c, i, error: String(error).slice(0, 200) });
			}
			const last = results.latency.at(-1);
			if (last.error && results.latency.filter((r) => r.error).length <= 3) console.error(`latency error ${c.path} ${c.fmtName} rtt ${c.rtt}: ${last.error}`);
			if (++done % 40 === 0) console.error(`latency ${done}/${total}`);
		}
	}
	await browser.close();
}

function printLatency() {
	console.log(`\n## Start latency, ${browserName} ${browserVersion}, latencyHint ${HINT}, N=${N_LATENCY} per cell, ms (median / p90 nearest-rank / min / max)${kbps ? `, bandwidth cap ${kbps} kbit/s` : ', unlimited bandwidth'}`);
	for (const fmtName of Object.keys(FORMATS)) {
		const [rate, bits] = FORMATS[fmtName];
		console.log(`\n${rate / 1000} kHz ${bits}-bit stereo FLAC (${(files[fmtName].length / 1e6).toFixed(2)} MB, piece 0 about ${((files[fmtName].length * 10_000) / DURATION_MS / 1e6).toFixed(2)} MB)\n`);
		console.log(row(['start', 'RTT', 'path', 'median', 'p90', 'min', 'max', 'n ok', 'errors', 'requests (median)']));
		console.log(row(['---', '---:', '---', '---:', '---:', '---:', '---:', '---:', '---:', '---:']));
		for (const preloaded of [false, true]) {
			for (const rtt of RTTS) {
				for (const path of ['old', 'engine']) {
					const all = results.latency.filter((r) => r.fmtName === fmtName && r.rtt === rtt && r.path === path && r.preloaded === preloaded);
					const ok = all.filter((r) => !r.error);
					const xs = ok.map((r) => r.audibleMs);
					console.log(row([preloaded ? 'src preloaded, then play()' : 'cold: src/open() + play()', rtt, path === 'old' ? 'old <audio>' : 'engine', fmt(median(xs)), fmt(quantile(xs, 0.9)), fmt(Math.min(...xs)), fmt(Math.max(...xs)), ok.length, all.length - ok.length, fmt(median(ok.map((r) => r.requests)), 0)]));
				}
			}
		}
		console.log('\nWhere the engine cold start goes (median ms): open() = fetch piece 0 + worklet open; the rest = play() to first audible');
		for (const rtt of RTTS) {
			const ok = results.latency.filter((r) => r.fmtName === fmtName && r.rtt === rtt && r.path === 'engine' && !r.preloaded && !r.error);
			console.log(`  RTT ${rtt}: open ${fmt(median(ok.map((r) => r.openMs)))}, play-to-audible ${fmt(median(ok.map((r) => r.audibleMs - r.openMs)))}, engine load (one time per page, before t0) ${fmt(median(ok.map((r) => r.loadMs)))}`);
		}
		console.log('Old path, median ms from src= to media events (cold): ');
		for (const rtt of RTTS) {
			const ok = results.latency.filter((r) => r.fmtName === fmtName && r.rtt === rtt && r.path === 'old' && !r.preloaded && !r.error);
			const ev = (k) => fmt(median(ok.map((r) => r.eventsMs[k]).filter((v) => v !== undefined)));
			console.log(`  RTT ${rtt}: loadedmetadata ${ev('loadedmetadata')}, canplay ${ev('canplay')}, playing ${ev('playing')}, first audible ${fmt(median(ok.map((r) => r.audibleMs)))}; server bytes written by first audible (median) ${fmt(median(ok.map((r) => r.requestList.reduce((s, q) => s + q.bytesBeforeAudible, 0))) / 1e6, 2)} MB; ranges ${JSON.stringify([...new Set(ok.flatMap((r) => r.requestList.map((q) => q.range)))])}`);
		}
	}
	const sample = results.latency.find((r) => !r.error)?.info;
	console.log(`\nAudioContext: ${JSON.stringify(sample)} (observer sees the graph, not the device; device output latency is not included on either side)`);
}

// ---- CPU ----
const clk = Number(spawnSync('getconf', ['CLK_TCK'], { encoding: 'utf8' }).stdout) || 100;
function procTicks(pid) {
	try {
		const f = readFileSync(`/proc/${pid}/stat`, 'utf8');
		const rest = f.slice(f.lastIndexOf(')') + 2).split(' ');
		return (Number(rest[11]) + Number(rest[12])) / clk;
	} catch {
		return null;
	}
}
async function sampleCpu(cdp) {
	const { processInfo } = await cdp.send('SystemInfo.getProcessInfo');
	return new Map(processInfo.map((p) => [p.id, { type: p.type, cdp: p.cpuTime, proc: procTicks(p.id) }]));
}
function diffCpu(a, b) {
	let cdp = 0;
	let proc = 0;
	const byType = {};
	for (const [id, now] of b) {
		const was = a.get(id);
		const d = now.cdp - (was?.cdp ?? 0);
		cdp += d;
		proc += (now.proc ?? 0) - (was?.proc ?? 0);
		byType[now.type] = (byType[now.type] ?? 0) + d;
	}
	return { cdp, proc, byType, procs: b.size, lost: [...a.keys()].filter((id) => !b.has(id)).length };
}

async function cpuOnce({ kind, fmtName }) {
	const browser = await launch();
	try {
		const cdp = await browser.newBrowserCDPSession();
		const page = await browser.newPage();
		await page.goto(`${base}/`);
		const run = nextRun(`cpu-${kind}-${fmtName}`);
		const pre = await sampleCpu(cdp);
		await callPage(page, 'prepCpu', { kind, run, track: fmtName, rtt: 0 });
		await sleep(1500);
		const c0 = await sampleCpu(cdp);
		const t0 = Date.now();
		const out = kind === 'idle-blank' ? (await sleep(60000), { audioSeconds: 0, events: [] }) : await page.evaluate(() => window.__cmp.start());
		const wallMs = Date.now() - t0;
		const c1 = await sampleCpu(cdp);
		const log = await (await fetch(`${base}/log/${run}`)).json();
		return { kind, fmtName, wallMs, ...diffCpu(c0, c1), prepCpu: diffCpu(pre, c0).cdp, audioSeconds: out.audioSeconds, events: out.events, requests: log.requests.length, sentMB: log.requests.reduce((s, r) => s + r.sent, 0) / 1e6 };
	} finally {
		await browser.close();
	}
}

async function runCpu() {
	const kinds = ['old-plain', 'old-webaudio', 'engine'].filter((k) => (process.env.CPU_KINDS ?? 'old-plain,old-webaudio,engine').split(',').includes(k));
	const jobs = [];
	for (const fmtName of Object.keys(FORMATS)) for (const kind of kinds) jobs.push({ kind, fmtName });
	let done = 0;
	for (let i = 0; i < N_CPU; i++) {
		const order = jobs.map((_, k) => jobs[(k + i * 2) % jobs.length]);
		for (const job of order) {
			try {
				results.cpu.push({ ...job, i, ...(await cpuOnce(job)) });
			} catch (error) {
				results.cpu.push({ ...job, i, error: String(error).slice(0, 200) });
			}
			console.error(`cpu ${++done}/${jobs.length * N_CPU} ${job.kind} ${job.fmtName}`);
		}
	}
	for (const kind of ['idle-blank', 'idle-context', 'idle-engine']) {
		for (let i = 0; i < Math.min(N_CPU, 3); i++) {
			try {
				results.cpu.push({ kind, fmtName: 'cd', i, ...(await cpuOnce({ kind, fmtName: 'cd' })) });
			} catch (error) {
				results.cpu.push({ kind, fmtName: 'cd', i, error: String(error).slice(0, 200) });
			}
			console.error(`cpu baseline ${kind}`);
		}
	}
}

async function runVerify() {
	for (const fmtName of Object.keys(FORMATS)) {
		for (const kind of ['old-webaudio', 'engine']) {
			const browser = await launch();
			try {
				const page = await browser.newPage();
				await page.goto(`${base}/`);
				const run = nextRun(`verify-${kind}-${fmtName}`);
				results.verify.push({ kind, fmtName, ...(await callPage(page, 'verify', { kind, run, track: fmtName, rtt: 0 })) });
			} catch (error) {
				results.verify.push({ kind, fmtName, error: String(error).slice(0, 200) });
			} finally {
				await browser.close();
			}
			console.error(`verify ${kind} ${fmtName}`);
		}
	}
}

function printCpu() {
	console.log(`\n## CPU over one 60 s play, headless ${browserName} ${browserVersion}, all browser processes (CDP SystemInfo.getProcessInfo cpuTime), N=${N_CPU} per cell; laptop-class CPU proxy, NOT phone battery`);
	const cell = (kind, fmtName) => results.cpu.filter((r) => r.kind === kind && (r.fmtName === fmtName || kind.startsWith('idle')) && !r.error);
	for (const fmtName of Object.keys(FORMATS)) {
		const [rate, bits] = FORMATS[fmtName];
		console.log(`\n${rate / 1000} kHz ${bits}-bit stereo FLAC\n`);
		console.log(row(['path', 'n', 'CPU-s per audio-minute (median)', 'range', '/proc cross-check (median)', 'audio s played (median)', 'by process type, median CPU-s', 'media events over all runs']));
		console.log(row(['---', '---:', '---:', '---:', '---:', '---:', '---', '---:']));
		for (const kind of ['old-plain', 'old-webaudio', 'engine']) {
			const rs = cell(kind, fmtName);
			const per = rs.map((r) => (r.cdp / r.audioSeconds) * 60);
			const types = [...new Set(rs.flatMap((r) => Object.keys(r.byType)))].sort();
			const byType = types.map((t) => `${t} ${fmt(median(rs.map((r) => r.byType[t] ?? 0)), 2)}`).join(', ');
			const tally = {};
			for (const r of rs) for (const e of r.events) tally[e] = (tally[e] ?? 0) + 1;
			const events = Object.entries(tally).map(([k, v]) => `${k}x${v}`).join(' ') || 'none';
			console.log(row([kind, rs.length, fmt(median(per), 2), `${fmt(Math.min(...per), 2)} to ${fmt(Math.max(...per), 2)}`, fmt(median(rs.map((r) => (r.proc / r.audioSeconds) * 60)), 2), fmt(median(rs.map((r) => r.audioSeconds)), 2), byType, events]));
		}
		const per = (kind) => cell(kind, fmtName).map((r) => (r.cdp / r.audioSeconds) * 60);
		const e = per('engine');
		for (const o of ['old-plain', 'old-webaudio']) {
			const x = per(o);
			console.log(`ratio engine / ${o}: ${fmt(median(e) / median(x), 2)}x (extremes ${fmt(Math.min(...e) / Math.max(...x), 2)}x to ${fmt(Math.max(...e) / Math.min(...x), 2)}x)`);
		}
	}
	console.log('\nBaselines, 60 s with no playback (CPU-s per 60 s)');
	for (const kind of ['idle-blank', 'idle-context', 'idle-engine']) {
		const rs = cell(kind, 'cd');
		console.log(`  ${kind}: n=${rs.length} median ${fmt(median(rs.map((r) => r.cdp)), 2)}, range ${fmt(Math.min(...rs.map((r) => r.cdp)), 2)} to ${fmt(Math.max(...rs.map((r) => r.cdp)), 2)}`);
	}
	const load = cell('engine', 'cd');
	console.log(`One-time engine load (wasm fetch, sha-256, compile, addModule, spawn, AudioContext), CPU-s before play: median ${fmt(median(load.map((r) => r.prepCpu)), 2)}`);
	console.log(`Process counts at end (median): engine ${median(load.map((r) => r.procs))}, old-plain ${median(cell('old-plain', 'cd').map((r) => r.procs))}`);
}

function printVerify() {
	console.log('\n## Did the work happen: one observed 60 s play per path (old via WebAudio, engine), observer worklet on the output');
	console.log(row(['format', 'path', 'audio s', 'observed s', 'silent ms after first sound', 'rms', 'peak']));
	console.log(row(['---', '---', '---:', '---:', '---:', '---:', '---:']));
	for (const v of results.verify) {
		if (v.error) console.log(row([v.fmtName, v.kind, `error ${v.error}`]));
		else console.log(row([v.fmtName, v.kind, fmt(v.audioSeconds, 2), fmt(v.observedSeconds, 2), fmt(v.silentMsAfterFirst, 1), fmt(v.rms, 3), fmt(v.peak, 3)]));
	}
}

// ---- the engine's own process() cost, with bench.mjs (main thread, as fast as it will go) ----
async function runProcess() {
	const browser = await launch();
	browserVersion = browser.version();
	const page = await browser.newPage();
	await page.goto(`${base}/`);
	for (const [label, url, outRate] of [['44.1k/16 -> out 48k', '/bench/cd.flac', 48_000], ['96k/24 -> out 48k', '/bench/hires.flac', 48_000]].filter(([, url]) => url.slice(7, -5) in FORMATS)) {
		for (let i = 0; i < N_CPU; i++) {
			const r = await page.evaluate(async ({ url, outRate }) => (await import('/bench.mjs')).processTiming({ url, seconds: 60, outRate }), { url, outRate });
			results.process.push({ label, ...r });
		}
	}
	await browser.close();
}

function printProcess() {
	console.log('\n## Engine process() per 128-frame call (bench.mjs processTiming: wasm engine on the page main thread, driven flat out; excludes push_piece and the worklet message hop)');
	console.log(row(['source', 'n', 'mean ms/call', 'p99 ms', 'max ms', 'budget ms', 'process() CPU-s per audio-minute (median)', 'fraction of budget (mean)']));
	console.log(row(['---', '---:', '---:', '---:', '---:', '---:', '---:', '---:']));
	for (const label of [...new Set(results.process.map((r) => r.label))]) {
		const rs = results.process.filter((r) => r.label === label);
		console.log(row([label, rs.length, fmt(median(rs.map((r) => r.meanMs)), 4), fmt(median(rs.map((r) => r.p99Ms)), 3), `${fmt(median(rs.map((r) => r.maxMs)), 2)} (worst ${fmt(Math.max(...rs.map((r) => r.maxMs)), 2)})`, fmt(rs[0].budgetMs, 2), fmt(median(rs.map((r) => (r.cpuMsPerAudioSecond * 60) / 1000)), 3), fmt(median(rs.map((r) => r.meanMs / r.budgetMs)), 4)]));
	}
}

try {
	results.env = { cores: cpus().length, loadavgAtStart: loadavg(), node: process.version, date: new Date().toISOString(), kbps };
	console.log(`compare.mjs mode=${mode}, ${cpus().length} cores, load average at start ${loadavg().map((x) => x.toFixed(2)).join(' ')}`);
	if (mode === 'all' || mode === 'latency') {
		await runLatency();
		printLatency();
	}
	if (mode === 'all' || mode === 'process') {
		await runProcess();
		printProcess();
	}
	if ((mode === 'all' || mode === 'cpu') && browserName === 'chromium') {
		await runCpu();
		await runVerify();
		printCpu();
		printVerify();
	}
	if (process.env.OUT) writeFileSync(process.env.OUT, JSON.stringify(results));
} finally {
	server.close();
	rmSync(dir, { recursive: true, force: true });
}
