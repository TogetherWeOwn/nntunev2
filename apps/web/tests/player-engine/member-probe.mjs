// Only this process can produce promotion evidence. Use the same session-bound
// grant and authenticated piece format as a member, with a fresh engine key.
import { readFileSync, writeFileSync } from 'node:fs';
import { chromium } from '@playwright/test';
import { build } from 'vite';

const origin = 'https://nntune.com';
const { PLAYER_SHA: sha, PLAYER_CANDIDATE: version, PLAYER_TAB: tab, PLAYER_TRACK: track } = process.env;

async function play({ tab, track }) {
	const requireOk = (condition) => {
		if (!condition) throw new Error('member playback failed');
	};
	const request = async (path, options) => {
		const response = await fetch(path, { ...options, mode: 'same-origin', cache: 'no-store', redirect: 'error' });
		requireOk(response.status === 200);
		return response;
	};
	const session = await (await request('/v1/me/likes/session')).json();
	const binding = session.session_binding;
	requireOk(session.protected_player === true && /^[\w-]{42}[AEIMQUYcgkosw048]$/.test(binding));
	const engine = await window.PlayerProbe.loadEngine();
	const { clientPub } = await engine.begin();
	const issued = await request('/v1/plays', {
		method: 'POST',
		headers: { 'content-type': 'application/json', 'x-nntune-session-binding': binding, 'x-nntune-browser-playback': '1' },
		body: JSON.stringify({ session_id: tab, track_id: track, client_pub: clientPub, protocol: engine.protocol })
	});
	requireOk(Number(issued.headers.get('x-nntune-playback-ttl')) > 22);
	const grant = await issued.json();
	requireOk(grant.sessionBinding === binding && grant.playbackSessionId === tab && grant.trackId === track &&
		typeof grant.playId === 'string' && /^[\w-]{1,512}$/.test(grant.playId) &&
		grant.protocol === engine.protocol && /^04[0-9a-f]{128}$/.test(grant.serverPub) && grant.durationMs >= 22000);
	const pieces = [];
	const playback = await engine.open({
		trackId: track, playId: grant.playId, serverPub: grant.serverPub, protocol: grant.protocol, durationMs: grant.durationMs,
		async fetchPiece(n) {
			const response = await request(`/v1/plays/pieces/${track}/${tab}/${grant.playId}/${n}`);
			requireOk(response.headers.get('content-type')?.split(';')[0] === 'application/octet-stream');
			const bytes = await response.arrayBuffer();
			requireOk(bytes.byteLength > 0);
			pieces.push(n);
			return { kind: 'piece', bytes };
		}
	});
	let samples = 0, power = 0, silence = 0, run = 0;
	const meter = engine.context.createScriptProcessor(4096, 2, 2);
	meter.onaudioprocess = ({ inputBuffer }) => {
		if (playback.positionMs() < 500) return;
		for (const sample of inputBuffer.getChannelData(0)) {
			samples++;
			power += sample * sample;
			run = sample === 0 ? run + 1 : 0;
			silence = Math.max(silence, run);
		}
	};
	engine.output.connect(meter);
	meter.connect(engine.context.destination);
	await playback.play();
	const deadline = performance.now() + 30000;
	while (playback.positionMs() < 21500) {
		requireOk(performance.now() < deadline && playback.state !== 'error');
		await new Promise(resolve => setTimeout(resolve, 25));
	}
	const pos = playback.positionMs();
	playback.close();
	engine.dispose();
	return { member: { tab: grant.playbackSessionId, protocol: grant.protocol, pieces }, samples, rms: Math.sqrt(power / samples), silence, pos };
}

async function probe() {
	const session = readFileSync(0, 'utf8');
	if (!session || !track || !/^[\w-]{1,512}$/.test(track) || !tab || !sha || !version) throw new Error();
	const bundle = await build({
		configFile: false, logLevel: 'silent',
		build: { write: false, lib: { entry: 'src/lib/player/engine/index.ts', name: 'PlayerProbe', formats: ['iife'] } }
	});
	const browser = await chromium.launch({ args: ['--autoplay-policy=no-user-gesture-required'] });
	try {
		const context = await browser.newContext({
			serviceWorkers: 'block',
			extraHTTPHeaders: { 'Cloudflare-Workers-Version-Overrides': `nntune-web="${version}"`, 'Cache-Control': 'no-cache' }
		});
		const page = await context.newPage();
		const checkBuild = async () => {
			const response = await page.goto(origin + '/api/build');
			if (response.status() !== 200 || response.url() !== origin + '/api/build' ||
				response.headers()['x-nntune-web-version'] !== version || (await response.json()).sha !== sha) throw new Error();
		};
		await checkBuild();
		const root = new URL('../../static/player-engine/', import.meta.url);
		const manifest = JSON.parse(readFileSync(new URL('current.json', root)));
		for (const name of ['current.json', manifest.wasm, manifest.worklet]) {
			const url = origin + '/player-engine/' + name;
			const response = await context.request.get(url, { maxRedirects: 0 });
			if (response.status() !== 200 || !(await response.body()).equals(readFileSync(new URL(name, root)))) throw new Error();
		}
		await context.addCookies([{ name: '__Host-nntune-session', value: session, url: origin + '/', secure: true, httpOnly: true }]);
		await page.evaluate(bundle[0].output[0].code + '\nwindow.PlayerProbe = PlayerProbe;');
		const result = await page.evaluate(play, { tab, track });
		const measured = Date.now();
		await checkBuild();
		writeFileSync(process.env.PLAYER_EVIDENCE, JSON.stringify({ version, sha, measured, ...result }), { flag: 'wx' });
	} finally {
		await browser.close();
	}
}

probe().catch(() => {
	console.error('Candidate identity or protected member playback could not be verified');
	process.exitCode = 1;
});
