// Runs in the browser, loaded by run-bench.mjs. Times the engine's process() call, the one
// the AudioWorklet makes every 128 frames, over a long sealed track.
import { Sealer, pieceSource } from '/support.mjs';

const quantile = (sorted, q) => sorted[Math.min(sorted.length - 1, Math.floor(sorted.length * q))];

/** Plays `seconds` of the FLAC at `url` through process() as fast as it will go, timing every call. */
export async function processTiming({ url, seconds, outRate }) {
	const glue = await import('/bench/glue.mjs');
	const manifest = await (await fetch('/player-engine/manifest.json')).json();
	glue.initSync({ module: await WebAssembly.compile(await (await fetch(`/player-engine/${manifest.wasm}`)).arrayBuffer()) });
	const file = new Uint8Array(await (await fetch(url)).arrayBuffer());
	const durationMs = seconds * 1000;
	const engine = new glue.Engine(outRate);
	const pub = engine.begin(crypto.getRandomValues(new Uint8Array(32)));
	const clientPub = Array.from(pub, (b) => b.toString(16).padStart(2, '0')).join('');
	const play = 'play-bench';
	const sealer = await Sealer.create({ clientPub, play, track: 'track-1', label: `nntune-piece-v${manifest.protocol}`, version: manifest.protocol });
	const { fetchPiece, count } = pieceSource({ sealer, file, durationMs });
	const pieces = [];
	for (let n = 0; n < count; n++) pieces.push((await fetchPiece(n, new AbortController().signal)).bytes);
	const enc = new TextEncoder();
	const serverPub = Uint8Array.from(sealer.serverPubHex.match(/../g), (p) => parseInt(p, 16));
	if (engine.open(enc.encode(play), enc.encode('track-1'), serverPub, durationMs) !== 0) throw new Error('open failed');

	const left = new Float32Array(128);
	const right = new Float32Array(128);
	const times = [];
	let next = 0;
	engine.set_playing(true);
	const loopStart = performance.now();
	const now = Math.floor(Date.now() / 1000);
	while (engine.state() !== 3 && times.length < 200_000) {
		if (next < count && (engine.starved() || engine.queued_pieces() === 0)) {
			if (engine.push_piece(next, new Uint8Array(pieces[next]), now) !== 0) throw new Error('push failed');
			next++;
		} else if (next >= count && engine.queued_pieces() === 0) {
			engine.finish_input();
		}
		const start = performance.now();
		engine.process(left, right);
		times.push(performance.now() - start);
	}
	const loopMs = performance.now() - loopStart;
	if (engine.fault() !== 0) throw new Error(`engine fault ${engine.fault()}`);
	const audioSeconds = (times.length * 128) / outRate;
	const sorted = [...times].sort((a, b) => a - b);
	const total = times.reduce((a, b) => a + b, 0);
	return {
		calls: times.length,
		audioSeconds,
		maxMs: sorted.at(-1),
		p99Ms: quantile(sorted, 0.99),
		p999Ms: quantile(sorted, 0.999),
		meanMs: total / times.length,
		cpuMsPerAudioSecond: total / audioSeconds,
		wallMsPerAudioSecond: loopMs / audioSeconds,
		budgetMs: (128 / outRate) * 1000,
		ended: engine.state() === 3,
		fileBytes: file.length
	};
}

/** Real worklet: open() to the first rendered audio, with a fetch that answers at once. */
export async function firstSample(engineModule, { seconds = 20 } = {}) {
	const support = await import('/support.mjs');
	const manifest = await (await fetch('/player-engine/manifest.json')).json();
	const runs = [];
	for (let i = 0; i < 5; i++) {
		const engine = await engineModule.loadEngine();
		const { clientPub } = await engine.begin();
		const play = `play-first-${i}`;
		const sealer = await support.Sealer.create({ clientPub, play, track: 'track-1', label: `nntune-piece-v${manifest.protocol}`, version: manifest.protocol });
		const file = support.flac({ seconds });
		const source = support.pieceSource({ sealer, file, durationMs: seconds * 1000 });
		const cap = support.capture(engine.context, engine.output);
		const t0 = performance.now();
		const playback = await engine.open({ trackId: 'track-1', playId: play, serverPub: sealer.serverPubHex, durationMs: seconds * 1000, fetchPiece: source.fetchPiece });
		const opened = performance.now() - t0;
		await playback.play();
		const playing = performance.now() - t0;
		await support.until(() => cap.left().some((v) => v !== 0), 4000, 5);
		const audible = performance.now() - t0;
		runs.push({ opened, playing, audible });
		cap.stop();
		engine.dispose();
	}
	const median = (key) => runs.map((r) => r[key]).sort((a, b) => a - b)[Math.floor(runs.length / 2)];
	return { runs, medianOpenMs: median('opened'), medianPlayingMs: median('playing'), medianAudibleMs: median('audible') };
}
