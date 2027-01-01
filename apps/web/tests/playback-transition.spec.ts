import { expect, type BrowserContext, type Locator, type Page, type Request, type TestInfo } from '@playwright/test';
import { analyseHandover, levelDb, spreadDb } from '../../../e2e/helpers/audio-probe.js';
import { audioEvent, installAudioProbe, readAudioProbe, waitForPageTime } from '../../../e2e/helpers/audio-probe-page.js';
import { PRIVATE_MUSIC } from '../../../e2e/helpers/private-music-journey.js';
import { privateStagingAudio } from '../../../e2e/helpers/private-staging-fixture.js';
import { PLAYBACK_PREFS_STORAGE_KEY } from '../src/lib/player/playbackPrefs.js';
import {
	fixtureCookie, hasFixtureSession, privateListeningRefusal, serveRangedAudio, test
} from './helpers/private-music-fixture.js';
import { nextButton, queueSong } from './helpers/library-page.js';
import { routeOnce } from './helpers/route-once.js';

const { library, player } = PRIVATE_MUSIC;
const listener = 'synthetic-listener';
const binding = 'A'.repeat(43);

type Clip = { id: string; title: string; playId: string; body: Buffer; type: 'audio/flac' | 'audio/wav'; durationMs: number };
type Env = { page: Page; context: BrowserContext; origin: string };

const clipId = (n: number) => `00000000-0000-4000-8000-${String(n).padStart(12, '0')}`;
const playId = (letter: string) => `private_browser_${letter.repeat(22)}`;

function tonePair(): Clip[] {
	const bodies = privateStagingAudio();
	const flac = (file: string) => bodies.find((tone) => tone.file === file)!.body;
	return [
		{ id: clipId(1), title: 'First Tone', playId: playId('a'), body: flac('tone-a.flac'), type: 'audio/flac', durationMs: 14_000 },
		{ id: clipId(2), title: 'Second Tone', playId: playId('b'), body: flac('tone-b.flac'), type: 'audio/flac', durationMs: 14_000 }
	];
}

function wav(hz: number, rmsDb: number, seconds: number) {
	const rate = 22_050, count = Math.round(rate * seconds), peak = Math.SQRT2 * 10 ** (rmsDb / 20) * 32_767;
	const body = Buffer.alloc(44 + count * 2);
	body.write('RIFF', 0); body.writeUInt32LE(36 + count * 2, 4); body.write('WAVEfmt ', 8); body.writeUInt32LE(16, 16);
	body.writeUInt16LE(1, 20); body.writeUInt16LE(1, 22); body.writeUInt32LE(rate, 24); body.writeUInt32LE(rate * 2, 28);
	body.writeUInt16LE(2, 32); body.writeUInt16LE(16, 34); body.write('data', 36); body.writeUInt32LE(count * 2, 40);
	for (let i = 0; i < count; i++) body.writeInt16LE(Math.round(peak * Math.sin((2 * Math.PI * hz * i) / rate)), 44 + i * 2);
	return body;
}

const levelClips = (levels: readonly number[]): Clip[] => levels.map((db, i) => ({
	id: clipId(i + 1), title: `Level ${i + 1}`, playId: playId('abc'[i]!), body: wav(330 + 110 * i, db, 20), type: 'audio/wav', durationMs: 20_000
}));

async function serve({ page, context, origin }: Env, clips: readonly Clip[], { grantDelayMs = 0, refuseEarly = 0 } = {}) {
	const grantUrl = origin + player.plays;
	const grants: { track_id: string; auto_advance?: boolean }[] = [];
	const granted = new Map<string, Clip>();
	let refusals = refuseEarly;
	const isListener = async (request: Request) => hasFixtureSession(await request.headerValue('cookie'), listener);
	await context.route('**/*', (route) => new URL(route.request().url()).origin === origin ? route.continue() : route.abort());
	await context.addCookies([{ name: fixtureCookie, value: listener, url: origin, httpOnly: true }]);
	await page.route(`${origin}/v1/me/likes/session`, async (route) => await isListener(route.request())
		? route.fulfill({ json: { session_binding: binding } }) : route.fulfill({ status: 401 }));
	await page.route(origin + library.api, async (route) => {
		if (!await isListener(route.request())) return route.fulfill({ status: 401 });
		return route.fulfill({ headers: { 'x-nntune-session-binding': binding },
			json: clips.map(({ id, title, durationMs }) => ({ id, title, duration_ms: durationMs })) });
	});
	await page.route(grantUrl, async (route) => {
		const request = route.request();
		if (request.method() !== 'POST' || !await isListener(request) ||
			await request.headerValue('x-nntune-browser-playback') !== '1' ||
			await request.headerValue('x-nntune-session-binding') !== binding) return route.fulfill({ status: 400 });
		const body = request.postDataJSON() ?? {};
		const clip = clips.find(({ id }) => id === body.track_id);
		if (!clip || typeof body.session_id !== 'string' || !/^[0-9a-f-]{36}$/.test(body.session_id) ||
			body.play_id !== undefined) return route.fulfill({ status: 400 });
		grants.push(body);
		if (grantDelayMs) await new Promise((resolve) => setTimeout(resolve, grantDelayMs));
		if (body.auto_advance && refusals > 0) {
			refusals--;
			return route.fulfill({ status: 403, json: privateListeningRefusal });
		}
		granted.set(`${grantUrl}/media/${clip.id}/${body.session_id}/${clip.playId}`, clip);
		return route.fulfill({ json: {
			trackId: clip.id, playbackSessionId: body.session_id, sessionBinding: binding,
			playId: clip.playId, durationMs: clip.durationMs
		} });
	});
	await page.route(`${grantUrl}/media/**`, async (route) => {
		const request = route.request();
		const clip = granted.get(request.url());
		if (!clip || request.method() !== 'GET' || !await isListener(request)) return route.fulfill({ status: 404 });
		return serveRangedAudio(route, clip.body, clip.type);
	});
	return { grantUrl, grants };
}

const setPrefs = (page: Page, prefs: { normalise: boolean; crossfadeSeconds: number }) =>
	page.addInitScript(([key, value]) => localStorage.setItem(key!, value!), [PLAYBACK_PREFS_STORAGE_KEY, JSON.stringify(prefs)]);

async function play({ page, origin }: Env, clips: readonly Clip[], grantUrl: string, { early = true } = {}) {
	await page.goto(origin + library.path);
	if (!early) await page.evaluate(() => { (globalThis as { __nntuneEarlyTransition?: boolean }).__nntuneEarlyTransition = false; });
	for (const { id } of clips) await queueSong(page.getByTestId(library.item).and(page.locator(`[${library.id}="${id}"]`)));
	const active = page.locator(player.currentQueueItem);
	await expect(active).toHaveAttribute(player.queueId, clips[0]!.id);
	const firstGrant = page.waitForRequest(grantUrl);
	await page.getByRole('region', { name: 'Player', exact: true }).getByRole('button', { name: 'Play', exact: true }).click();
	const session: string = (await firstGrant).postDataJSON().session_id;
	const source = (clip: Clip) => `${grantUrl}/media/${clip.id}/${session}/${clip.playId}`;
	const audio = page.locator('audio[data-testid="audio-player"]:not([data-retiring])');
	await expect(audio).toHaveJSProperty('currentSrc', source(clips[0]!));
	await expect.poll(() => audio.evaluate((node: HTMLAudioElement) => !node.paused && node.currentTime > 0.3)).toBe(true);
	return { audio, active, source };
}

async function seekToTail(audio: Locator, seconds: number) {
	await expect.poll(() => audio.evaluate((node: HTMLAudioElement) =>
		node.buffered.length > 0 && node.buffered.start(0) <= 0.05 && node.buffered.end(node.buffered.length - 1) >= node.duration - 0.5)).toBe(true);
	await audio.evaluate((node: HTMLAudioElement, left) => { node.currentTime = node.duration - left; }, seconds);
}

async function recordHandover(page: Page, outgoing: string) {
	const ended = await audioEvent(page, 'ended', outgoing);
	await waitForPageTime(page, ended.t + 1800);
	const probe = await readAudioProbe(page);
	expect(probe.taps, 'no audio reached the destination, so nothing here was measured').toBeGreaterThan(0);
	return probe;
}

const transitionMarks = (page: Page) => page.evaluate(() => performance.getEntriesByType('mark')
	.filter(({ name }) => name.startsWith('nntune:transition:'))
	.map((mark) => ({ name: mark.name.slice('nntune:transition:'.length), detail: (mark as PerformanceMark).detail })));

async function report(testInfo: TestInfo, name: string, data: unknown) {
	testInfo.annotations.push({ type: name, description: JSON.stringify(data) });
	await testInfo.attach(name, { body: JSON.stringify(data, null, 2), contentType: 'application/json' });
}

const round = (value: number) => Math.round(value * 10) / 10;

test('gapless: the next track follows the old one with no silent gap, where the end-of-track advance leaves one', async ({ context, origin }, testInfo) => {
	test.setTimeout(120_000);
	const clips = tonePair(), [first, second] = clips as [Clip, Clip];

	const measure = async (early: boolean) => {
		const page = await context.newPage();
		const env = { page, context, origin };
		await installAudioProbe(page);
		await setPrefs(page, { normalise: false, crossfadeSeconds: 0 });
		const { grantUrl } = await serve(env, clips, { grantDelayMs: 400 });
		const { audio, source } = await play(env, clips, grantUrl, { early });
		await seekToTail(audio, 4);
		const handover = analyseHandover(await recordHandover(page, source(first)), source(first), source(second));
		const marks = (await transitionMarks(page)).map(({ name }) => name);
		await page.close();
		return { handover, marks };
	};
	const baseline = await measure(false);
	const gapless = await measure(true);
	await report(testInfo, 'gapless', {
		baselineGapMs: round(baseline.handover.gapMs), gaplessGapMs: round(gapless.handover.gapMs),
		baselineOverlapMs: round(baseline.handover.overlapMs), gaplessOverlapMs: round(gapless.handover.overlapMs),
		marks: gapless.marks
	});

	expect(baseline.marks).toEqual([]);
	expect(baseline.handover.gapMs, 'the end-of-track advance waits for a grant, so the probe must see that silence').toBeGreaterThan(300);
	expect(gapless.marks).toEqual(expect.arrayContaining(['committed', 'settled']));
	expect(gapless.handover.gapMs).toBeLessThan(80);
	expect(gapless.handover.gapMs).toBeLessThan(baseline.handover.gapMs / 4);
});

for (const normalise of [false, true]) {
	test(`crossfade: two tracks blend at constant power with normalise ${normalise ? 'on' : 'off'}`, async ({ page, context, origin }, testInfo) => {
		test.setTimeout(120_000);
		const env = { page, context, origin }, clips = tonePair(), [first, second] = clips as [Clip, Clip];
		await installAudioProbe(page);
		await setPrefs(page, { normalise, crossfadeSeconds: 4 });
		const { grantUrl } = await serve(env, clips);
		const { audio, active, source } = await play(env, clips, grantUrl);
		await seekToTail(audio, 8);
		const probe = await recordHandover(page, source(first));
		const handover = analyseHandover(probe, source(first), source(second));
		const marks = await transitionMarks(page);
		await report(testInfo, `crossfade-normalise-${normalise ? 'on' : 'off'}`, {
			overlapMs: round(handover.overlapMs), gapMs: round(handover.gapMs), steadyDb: round(handover.steadyDb),
			minDb: round(handover.minDb), maxDb: round(handover.maxDb), peak: Number(handover.peak.toFixed(3)),
			overlap: marks.find(({ name }) => name === 'overlap')?.detail
		});

		expect(handover.overlapMs).toBeGreaterThan(3000);
		expect(handover.overlapMs).toBeLessThan(5000);
		expect(handover.gapMs).toBe(0);
		expect(handover.minDb, 'the blend never drops more than 1.5 dB below the steady level').toBeGreaterThanOrEqual(-1.5);
		expect(handover.maxDb, 'the blend never rises more than 3 dB above the steady level').toBeLessThanOrEqual(3);
		expect(handover.peak, 'no clipping').toBeLessThanOrEqual(1);
		await expect(active).toHaveAttribute(player.queueId, second.id);
		await expect(page.locator('audio[data-testid="audio-player"]')).toHaveCount(1);
		await expect(page.locator('audio[data-retiring]')).toHaveCount(0);
	});
}

for (const normalise of [false, true]) {
	test(`normalise ${normalise ? 'on' : 'off'}: three tracks recorded at very different loudness`, async ({ page, context, origin }, testInfo) => {
		test.setTimeout(150_000);
		const env = { page, context, origin }, nominal = [-23, -17, -10], clips = levelClips(nominal);
		await installAudioProbe(page);
		await setPrefs(page, { normalise, crossfadeSeconds: 0 });
		const { grantUrl } = await serve(env, clips);
		const { source } = await play(env, clips, grantUrl);
		const levels: number[] = [];
		for (const [i, clip] of clips.entries()) {
			if (i > 0) await nextButton(page).click();
			const started = await audioEvent(page, 'playing', source(clip));
			await waitForPageTime(page, started.t + 12_100);
			levels.push(levelDb((await readAudioProbe(page)).samples, started.t + 8000, started.t + 12_000));
		}
		await report(testInfo, `loudness-normalise-${normalise ? 'on' : 'off'}`, {
			nominalDbfs: nominal, measuredDbfs: levels.map(round), spreadDb: round(spreadDb(levels))
		});

		if (normalise) {
			expect(spreadDb(levels)).toBeLessThan(1.5);
			for (const level of levels) expect(Math.abs(level + 16)).toBeLessThan(1.5);
		} else {
			expect(spreadDb(levels)).toBeGreaterThan(10);
			levels.forEach((level, i) => expect(Math.abs(level - nominal[i]!)).toBeLessThan(1));
		}
	});
}

test('the element volume still scales the sound with normalise on, and is not levelled back up', async ({ page, context, origin }, testInfo) => {
	test.setTimeout(90_000);
	const env = { page, context, origin }, clips = levelClips([-17]);
	await installAudioProbe(page);
	await setPrefs(page, { normalise: true, crossfadeSeconds: 0 });
	const { grantUrl } = await serve(env, clips);
	const { audio, source } = await play(env, clips, grantUrl);
	const started = await audioEvent(page, 'playing', source(clips[0]!));
	await waitForPageTime(page, started.t + 9000);
	const full = levelDb((await readAudioProbe(page)).samples, started.t + 7000, started.t + 9000);
	await audio.evaluate((node: HTMLAudioElement) => { node.volume = 0.5; });
	const lowered = await page.evaluate(() => performance.now());
	await waitForPageTime(page, lowered + 4000);
	const half = levelDb((await readAudioProbe(page)).samples, lowered + 2500, lowered + 4000);
	await report(testInfo, 'volume', { fullDbfs: round(full), halfVolumeDbfs: round(half), dropDb: round(full - half) });

	expect(Math.abs(full + 16)).toBeLessThan(1.5);
	expect(Math.abs(full - half - 6)).toBeLessThan(1.5);
});

test('a refused early grant changes nothing: the track plays on and the end of track still advances', async ({ page, context, origin }, testInfo) => {
	test.setTimeout(120_000);
	const env = { page, context, origin }, clips = tonePair(), [first, second] = clips as [Clip, Clip];
	await installAudioProbe(page);
	await setPrefs(page, { normalise: false, crossfadeSeconds: 0 });
	const { grantUrl, grants } = await serve(env, clips, { refuseEarly: 1 });
	const { audio, active, source } = await play(env, clips, grantUrl);
	await seekToTail(audio, 4);
	await page.waitForFunction(() => performance.getEntriesByName('nntune:transition:refused').length > 0, undefined, { timeout: 15_000 });

	const state = await audio.evaluate((node: HTMLAudioElement) => ({ paused: node.paused, ended: node.ended, left: node.duration - node.currentTime }));
	expect(state.paused).toBe(false);
	expect(state.left).toBeGreaterThan(0.5);
	await expect(audio).toHaveJSProperty('currentSrc', source(first));
	await expect(active).toHaveAttribute(player.queueId, first.id);
	await expect(page.getByRole('status').and(page.getByTestId('queue-announcement'))).not.toHaveText('Could not start playback.');

	await expect(active).toHaveAttribute(player.queueId, second.id, { timeout: 15_000 });
	await expect(audio).toHaveJSProperty('currentSrc', source(second));
	await expect.poll(() => audio.evaluate((node: HTMLAudioElement) => !node.paused && node.currentTime > 0.2)).toBe(true);
	await report(testInfo, 'refused-early-grant', { grants: grants.map(({ track_id, auto_advance }) => `${track_id.slice(-1)}${auto_advance ? ' auto' : ''}`) });
	expect(grants.filter(({ track_id, auto_advance }) => track_id === second.id && auto_advance)).toHaveLength(2);
});

test('a late auto-advance reply starts the next song with the original grant', async ({ page, context, origin }) => {
	const env = { page, context, origin }, clips = tonePair(), [first, second] = clips as [Clip, Clip];
	const { grantUrl, grants } = await serve(env, clips);
	const { audio, active, source } = await play(env, clips, grantUrl);
	let crossedEnd = false;
	await routeOnce(page, grantUrl, async (route) => {
		crossedEnd = await audio.evaluate((node: HTMLAudioElement) => {
			if (node.ended) return false;
			return new Promise<boolean>((resolve) => node.addEventListener('ended', (event) => resolve(event.isTrusted), { once: true }));
		});
		await route.fallback();
	});
	await seekToTail(audio, 4);
	await expect(active).toHaveAttribute(player.queueId, second.id, { timeout: 15_000 });
	await expect(audio).toHaveJSProperty('currentSrc', source(second));
	await expect.poll(() => audio.evaluate((node: HTMLAudioElement) => !node.paused && node.currentTime > 0.2)).toBe(true);
	expect(crossedEnd).toBe(true);
	const session_id = source(first).split('/').at(-2);
	expect(grants).toEqual([{ track_id: first.id, session_id }, { track_id: second.id, session_id, auto_advance: true }]);
});
