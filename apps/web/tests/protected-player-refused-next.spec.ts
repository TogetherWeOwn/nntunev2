import { createHash } from 'node:crypto';
import { expect, type Page } from '@playwright/test';
import { PRIVATE_MUSIC } from '../../../e2e/helpers/private-music-journey.js';
import { hideNoSongs } from './helpers/hidden-list.js';
import { nextButton, queueSong } from './helpers/library-page.js';
import { expectPlaybackRefusal, fixtureCookie, test as base } from './helpers/private-music-fixture.js';

const { library, player } = PRIVATE_MUSIC;
const binding = 'A'.repeat(43);
const protocol = 2;
const serverPub = `04${'ab'.repeat(64)}`;
const wasm = Buffer.from([0, 97, 115, 109, 1, 0, 0, 0]);
const first = { id: '00000000-0000-4000-8000-000000000101', title: 'First tone', duration_ms: 60_000 };
const next = { id: '00000000-0000-4000-8000-000000000102', title: 'Next tone', duration_ms: 60_000 };

// Keep Web Audio running in the browser while controlling the worklet's open reply.
const worklet = (refuse: boolean) => `
class Tone extends AudioWorkletProcessor {
	constructor() {
		super();
		this.session = 0;
		this.playing = false;
		this.frames = 0;
		this.port.onmessage = ({ data: msg }) => {
			if (msg.type === 'begin') {
				const pub = new Uint8Array(65);
				pub[0] = 4;
				this.port.postMessage({ type: 'reply', id: msg.id, pub: pub.buffer });
			} else if (msg.type === 'open') {
				const refused = ${refuse} && msg.session === 2;
				if (!refused) {
					this.session = msg.session;
					this.pending = 0;
					this.frames = 0;
				}
				this.port.postMessage({ type: 'reply', id: msg.id, code: refused ? 1 : 0 });
			} else if (msg.session === this.session) {
				if (msg.type === 'close') this.playing = false;
				if (msg.type === 'play') this.playing = msg.playing;
				if (msg.type === 'seek') {
					this.frames = Math.round(msg.ms * sampleRate / 1000);
					this.port.postMessage({ type: 'reply', id: msg.id, code: 0 });
					this.pending = msg.seq;
				}
				if (msg.type === 'piece') { this.status(this.pending); this.pending = 0; }
				if (msg.type === 'play') this.status();
			}
		};
		this.port.postMessage({ type: 'ready', protocol: ${protocol} });
	}
	status(seekSeq = 0) {
		this.port.postMessage({
			type: 'status', state: this.playing ? 'playing' : 'paused', fault: 0, hasInfo: true,
			positionMs: this.frames * 1000 / sampleRate, decodedUntilMs: 10_000,
			starved: false, queued: 1, seekReady: seekSeq !== 0, seekSeq, lateMs: -1, at: currentTime
		});
	}
	process(_inputs, [output]) {
		if (this.playing && !this.pending) {
			for (const channel of output) {
				for (let i = 0; i < channel.length; i++) {
					channel[i] = (this.session === 2 ? 0.5 : 0.25) * Math.sin((this.frames + i) * 2 * Math.PI * 440 / sampleRate);
				}
			}
			this.frames += output[0].length;
		}
		return true;
	}
}
registerProcessor('nntune-engine', Tone);
`;

const test = base.extend<{ refuse: boolean }>({
	refuse: [true, { option: true }],
	privateMediaMiddleware: async ({ refuse }, use) => {
		await use((request, response, next) => {
			if (request.url !== '/player-engine/engine.fixture.js') return next();
			response.setHeader('content-type', 'text/javascript');
			response.end(worklet(refuse));
		});
	}
});
test.use({ bypassCSP: true });

async function start(page: Page, origin: string) {
	const context = page.context();
	await context.route('**/*', (route) => new URL(route.request().url()).origin === origin ? route.continue() : route.abort());
	await context.addCookies([{ name: fixtureCookie, value: 'protected-next-listener', url: origin, httpOnly: true }]);
	await hideNoSongs(page);
	await page.route(`${origin}/v1/me/likes/session`, (route) => route.fulfill({ json: { session_binding: binding, protected_player: true } }));
	await page.route(origin + library.api, (route) => route.fulfill({
		headers: { 'x-nntune-session-binding': binding }, json: [first, next]
	}));
	const grants: string[] = [];
	let resumes = 0;
	let activePlayId: string | undefined;
	await page.route(origin + player.plays, (route) => {
		const input = route.request().postDataJSON();
		if (input?.check) return route.fulfill({ json: { playing: false } });
		const track = [first, next].find(({ id }) => id === input?.track_id);
		if (!track || (!input.client_pub && (!input.play_id || input.protocol !== protocol))) return route.fulfill({ status: 400 });
		if (input.play_id && input.play_id !== activePlayId) {
			return route.fulfill({ status: 404, json: { code: 'not_found', message: 'Playback expired', retryable: false } });
		}
		if (input.client_pub) grants.push(track.id);
		else resumes += 1;
		activePlayId = input.play_id ?? `protected_browser_${String(grants.length).padStart(22, 'a')}`;
		return route.fulfill({ headers: { 'x-nntune-playback-ttl': '60', 'x-nntune-playback-resume': '1' }, json: {
			trackId: track.id, playbackSessionId: input.session_id, sessionBinding: binding,
			playId: activePlayId, durationMs: track.duration_ms, ...(input.client_pub && { protocol, serverPub })
		} });
	});
	await page.route(`${origin}/v1/plays/pieces/**`, (route) => route.fulfill({ body: 'fixture piece', contentType: 'application/octet-stream' }));
	await page.route(`${origin}/player-engine/current.json`, (route) => route.fulfill({ json: {
		protocol, wasm: 'engine.fixture.wasm', worklet: 'engine.fixture.js',
		sha256: createHash('sha256').update(wasm).digest('hex')
	} }));
	await page.route(`${origin}/player-engine/engine.fixture.wasm`, (route) => route.fulfill({ body: wasm, contentType: 'application/wasm' }));
	await page.addInitScript(() => {
		GainNode.prototype.connect = new Proxy(GainNode.prototype.connect, {
			apply(connect, gain: GainNode, args: unknown[]) {
				if (args[0] === gain.context.destination) {
					const meter = gain.context.createAnalyser();
					Reflect.apply(connect, gain, [meter]);
					Object.assign(window, { protectedOutputPeak: () => {
						const samples = new Float32Array(meter.fftSize);
						meter.getFloatTimeDomainData(samples);
						return Math.max(...samples.map(Math.abs));
					} });
				}
				return Reflect.apply(connect, gain, args);
			}
		});
	});
	const peak = () => page.evaluate(() => (window as Window & { protectedOutputPeak?: () => number }).protectedOutputPeak?.() ?? Number.NaN);
	const transport = page.getByRole('group', { name: 'Playback controls', exact: true });
	const play = transport.getByRole('button', { name: 'Play', exact: true });
	const pause = transport.getByRole('button', { name: 'Pause', exact: true });
	const selected = page.locator(player.currentQueueItem);

	await page.goto(origin + library.path);
	for (const track of [first, next]) {
		await queueSong(page.getByTestId(library.item).and(page.locator(`[${library.id}="${track.id}"]`)));
	}
	await play.click();
	await expect(page.getByTestId(player.audio)).toHaveAttribute('data-protected', '');
	await expect(pause).toBeVisible();
	await expect.poll(peak).toBeGreaterThan(0.1);

	return { play, pause, peak, selected, grants, resumes: () => resumes };
}

test('a refused protected Next silences playback and leaves Play available for the selected song', async ({ page, origin }) => {
	const { play, pause, peak, selected, grants, resumes } = await start(page, origin);
	// A second decoder open would be refused by the worklet. Resume must keep the first one.
	await pause.click();
	await expect.poll(peak).toBeLessThan(0.001);
	await play.click();
	await expect.poll(peak).toBeGreaterThan(0.1);
	expect(resumes()).toBe(1);

	await nextButton(page).click();
	await expectPlaybackRefusal(page);
	await expect(selected).toHaveAttribute(player.queueId, first.id);
	await expect.poll(peak).toBeLessThan(0.001);
	await expect(play).toBeVisible();

	await play.click();
	await expect(selected).toHaveAttribute(player.queueId, first.id);
	await expect(pause).toBeVisible();
	await expect.poll(peak).toBeGreaterThan(0.1);

	await nextButton(page).click();
	await expect(selected).toHaveAttribute(player.queueId, next.id);
	await expect(pause).toBeVisible();
	await expect.poll(peak).toBeGreaterThan(0.1);
	expect(grants).toEqual([first.id, next.id, first.id, next.id]);
});

test.describe('Next during a stalled protected seek', () => {
	test.use({ refuse: false });
	for (const mode of ['same turn', 'separate presses', 'pause only']) {
		test(mode, async ({ page, origin }) => {
			await page.addInitScript(() => {
				const actions = new Map<string, MediaSessionActionHandler>();
				navigator.mediaSession.setActionHandler = (action, handler) => {
					if (handler) actions.set(action, handler);
					else actions.delete(action);
				};
				Object.assign(window, { replay: () => {
					actions.get('pause')!({ action: 'pause' });
					actions.get('play')!({ action: 'play' });
				} });
			});
			const { play, pause, peak, selected, grants } = await start(page, origin);
			const release = Promise.withResolvers<void>();
			const held = Promise.withResolvers<void>();
			const delivered = Promise.withResolvers<void>();
			await page.route(`${origin}/v1/plays/pieces/${first.id}/**`, async (route) => {
				held.resolve();
				await release.promise;
				await route.fulfill({ body: 'fixture piece', contentType: 'application/octet-stream' });
				delivered.resolve();
			});
			try {
				await page.getByRole('slider', { name: 'Seek', exact: true }).click();
				await held.promise;
				await expect.poll(peak).toBeLessThan(0.001);
				if (mode === 'same turn') await page.evaluate(() => (window as Window & { replay(): void }).replay());
				else {
					await pause.click();
					if (mode === 'separate presses') await play.click();
				}
				await nextButton(page).click();
				await expect(selected).toHaveAttribute(player.queueId, next.id);
			} finally {
				release.resolve();
			}
			const paused = mode === 'pause only';
			await delivered.promise;
			await expect(paused ? play : pause).toBeVisible();
			if (paused) await expect.poll(peak).toBeLessThan(0.001);
			else await expect.poll(peak).toBeGreaterThan(0.4);
			await expect(selected).toHaveAttribute(player.queueId, next.id);
			expect(grants).toEqual(paused ? [first.id] : [first.id, next.id]);
		});
	}
});
