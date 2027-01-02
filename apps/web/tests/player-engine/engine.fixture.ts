import { expect, test, type Page } from '@playwright/test';

async function load(page: Page) {
	page.on('pageerror', (error) => {
		throw error;
	});
	await page.goto('/');
	await page.waitForFunction(() => (window as unknown as { ready?: boolean }).ready === true);
	await page.mouse.click(10, 10);
}

type Win = any;

/** A browser with no sound output keeps its AudioContext suspended forever, so real-time playback cannot be tested there. */
async function loadRealtime(page: Page) {
	await load(page);
	const running = await page.evaluate(async () => {
		const context = new AudioContext();
		await Promise.race([context.resume(), new Promise((resolve) => setTimeout(resolve, 1500))]);
		const state = context.state;
		void context.close();
		return state === 'running';
	});
	test.skip(!running, 'this browser has no audio output device here');
}

test('plays, pauses, resumes, seeks and crosses a piece boundary', async ({ page }) => {
	await loadRealtime(page);
	const r = await page.evaluate(async () => {
		const { support, engine } = window as Win;
		const { rms, frequency, longestSilence, wait, until } = support;
		const h = await support.session(engine, { seconds: 25 });
		const { playback, cap, source, events } = h;
		const rate = h.sampleRate;
		const out: Record<string, unknown> = { rate, openMs: h.openMs, stateAfterOpen: playback.state, duration: playback.durationMs };

		const playStart = performance.now();
		await playback.play();
		out.playMs = performance.now() - playStart;
		out.stateAfterPlay = playback.state;
		const m0 = cap.mark();
		await wait(2500);
		const left = cap.left(m0);
		const right = cap.right(m0);
		out.firstSecond = { rms: rms(left), hzLeft: frequency(left.subarray(rate * 0.5), rate), hzRight: frequency(right.subarray(rate * 0.5), rate) };
		out.pos1 = playback.positionMs();

		playback.pause();
		await wait(400);
		const p0 = playback.positionMs();
		const m1 = cap.mark();
		await wait(600);
		out.pause = { drift: playback.positionMs() - p0, rms: rms(cap.left(m1)), state: playback.state };

		await playback.play();
		await wait(1000);
		out.resumeAdvance = playback.positionMs() - p0;

		let before = source.log.length;
		await playback.seek(20_000);
		out.seekFar = { pos: playback.positionMs(), fetched: source.log.slice(before).map((l: any) => l.n) };
		const m2 = cap.mark();
		await wait(1200);
		const far = cap.left(m2);
		out.afterSeekFar = { rms: rms(far), hz: frequency(far.subarray(rate * 0.3), rate), pos: playback.positionMs() };

		before = source.log.length;
		await playback.seek(8_500);
		out.seekBack = { pos: playback.positionMs(), fetched: source.log.slice(before).map((l: any) => l.n) };
		const m3 = cap.mark();
		const t3 = events.length;
		await wait(3000);
		const across = cap.left(m3);
		out.acrossBoundary = {
			pos: playback.positionMs(),
			hz: frequency(across.subarray(rate * 0.3), rate),
			silence: longestSilence(across.subarray(rate * 0.3)),
			fetched: source.log.slice(before).map((l: any) => l.n),
			times: events.slice(t3).filter((e: any) => e.type === 'time').length,
			buffered: playback.bufferedUntilMs()
		};

		await playback.seek(24_000);
		await until(() => events.some((e: any) => e.type === 'ended'), 6000);
		out.end = { ended: events.some((e: any) => e.type === 'ended'), state: playback.state, pos: playback.positionMs() };
		out.states = events.filter((e: any) => e.type === 'state').map((e: any) => e.detail);
		playback.close();
		out.afterClose = playback.state;
		h.engine.dispose();
		return out;
	});
	console.log(JSON.stringify(r));
	const x = r as any;

	expect(x.stateAfterOpen).toMatch(/loading|paused/);
	expect(x.stateAfterPlay).toBe('playing');
	expect(x.firstSecond.rms).toBeGreaterThan(0.1);
	expect(x.firstSecond.hzLeft).toBeGreaterThan(435);
	expect(x.firstSecond.hzLeft).toBeLessThan(445);
	expect(x.firstSecond.hzRight).toBeGreaterThan(870);
	expect(x.firstSecond.hzRight).toBeLessThan(890);
	expect(x.pos1).toBeGreaterThan(1800);
	expect(x.pos1).toBeLessThan(3500);

	expect(x.pause.state).toBe('paused');
	expect(Math.abs(x.pause.drift)).toBeLessThan(60);
	expect(x.pause.rms).toBeLessThan(0.001);
	expect(x.resumeAdvance).toBeGreaterThan(600);

	expect(x.seekFar.fetched).toContain(2);
	expect(x.seekFar.fetched).not.toContain(0);
	expect(x.seekFar.pos).toBeGreaterThan(19_900);
	expect(x.seekFar.pos).toBeLessThan(20_500);
	expect(x.afterSeekFar.rms).toBeGreaterThan(0.1);
	expect(Math.abs(x.afterSeekFar.hz - 440)).toBeLessThan(6);
	expect(x.afterSeekFar.pos).toBeGreaterThan(21_000);

	expect(x.seekBack.fetched).toEqual([]);
	expect(Math.abs(x.seekBack.pos - 8500)).toBeLessThan(500);
	expect(x.acrossBoundary.pos).toBeGreaterThan(11_000);
	expect(Math.abs(x.acrossBoundary.hz - 440)).toBeLessThan(6);
	expect(x.acrossBoundary.silence).toBeLessThan(200);
	expect(x.acrossBoundary.fetched.every((n: number) => n === 1)).toBe(true);
	expect(x.acrossBoundary.times).toBeGreaterThanOrEqual(8);
	expect(x.acrossBoundary.times).toBeLessThanOrEqual(16);
	expect(x.acrossBoundary.buffered).toBeGreaterThan(x.acrossBoundary.pos);

	expect(x.end.ended).toBe(true);
	expect(x.end.state).toBe('ended');
	expect(x.afterClose).toBe('idle');
});

test('sound starts while the first piece is still arriving', async ({ page }) => {
	await loadRealtime(page);
	const r = await page.evaluate(async () => {
		const { support, engine } = window as Win;
		const { rms, frequency, longestSilence, wait } = support;
		const h = await support.session(engine, { seconds: 25, link: (n: number) => (n === 0 ? { gapMs: 120 } : null) });
		await h.playback.play();
		const m = h.cap.mark();
		await wait(1500);
		const heard = h.cap.left(m).subarray(h.sampleRate * 0.3);
		const out = {
			arrived: h.source.log[0].doneAt !== undefined,
			rms: rms(heard),
			hz: frequency(heard, h.sampleRate),
			silence: longestSilence(heard),
			requests: h.source.log.length
		};
		h.engine.dispose();
		return out;
	});
	const x = r as any;
	expect(x.arrived).toBe(false);
	expect(x.requests).toBe(1);
	expect(x.rms).toBeGreaterThan(0.1);
	expect(Math.abs(x.hz - 440)).toBeLessThan(6);
	expect(x.silence).toBeLessThan(200);
});

test('a first piece that breaks off after sound started plays on once it is asked for again', async ({ page }) => {
	await loadRealtime(page);
	const r = await page.evaluate(async () => {
		const { support, engine } = window as Win;
		const { rms, frequency, longestSilence, until } = support;
		const h = await support.session(engine, { seconds: 25, link: (n: number, attempt: number) => (n === 0 ? { gapMs: 20, cutAfter: attempt === 1 ? 10 : undefined } : null) });
		await h.playback.play();
		const m = h.cap.mark();
		await until(() => h.playback.positionMs() > 6_000, 9_000);
		const heard = h.cap.left(m).subarray(h.sampleRate * 0.3);
		const out = {
			attempts: h.source.log.filter((l: any) => l.n === 0).length,
			errors: h.events.filter((e: any) => e.type === 'error').length,
			state: h.playback.state,
			position: h.playback.positionMs(),
			rms: rms(heard),
			hz: frequency(heard, h.sampleRate),
			silence: longestSilence(heard)
		};
		h.engine.dispose();
		return out;
	});
	const x = r as any;
	expect(x.attempts).toBe(2);
	expect(x.errors).toBe(0);
	expect(x.state).toBe('playing');
	expect(x.position).toBeGreaterThan(6_000);
	expect(x.rms).toBeGreaterThan(0.1);
	expect(Math.abs(x.hz - 440)).toBeLessThan(2);
	expect(x.silence).toBeLessThan(200);
});

test('a budget refusal shows buffering and recovers at Retry-After', async ({ page }) => {
	await loadRealtime(page);
	const r = await page.evaluate(async () => {
		const { support, engine } = window as Win;
		const { rms, wait, until } = support;
		const h = await support.session(engine, {
			seconds: 25,
			script: (n: number, attempt: number) => (n === 2 && attempt === 1 ? { kind: 'budget', retryAfterSeconds: 1 } : null)
		});
		const { playback, cap, source, events } = h;
		await playback.play();
		const asked = performance.now();
		await playback.seek(22_000);
		const waited = performance.now() - asked;
		const seen = events.filter((e: any) => e.type === 'state').map((e: any) => e.detail);
		const m = cap.mark();
		await until(() => playback.state === 'playing', 4000);
		await wait(800);
		const out = {
			waited,
			seen,
			attempts: source.log.filter((l: any) => l.n === 2).length,
			gap: source.log.filter((l: any) => l.n === 2).map((l: any) => l.at).reduce((a: number, b: number) => b - a),
			state: playback.state,
			pos: playback.positionMs(),
			rms: rms(cap.left(m))
		};
		h.engine.dispose();
		return out;
	});
	const x = r as any;
	expect(x.seen).toContain('buffering');
	expect(x.attempts).toBe(2);
	expect(x.gap).toBeGreaterThan(900);
	expect(x.waited).toBeGreaterThan(900);
	expect(x.state).toBe('playing');
	expect(x.pos).toBeGreaterThan(22_300);
	expect(x.rms).toBeGreaterThan(0.1);
});

test('a budget refusal on the first piece does not hold open, and another selection starts at once', async ({ page }) => {
	await load(page);
	const r = await page.evaluate(async () => {
		const { support, engine } = window as Win;
		const { until, wait } = support;
		const waiting = await support.session(engine, {
			seconds: 25,
			script: (n: number, attempt: number) => (n === 0 && attempt === 1 ? { kind: 'budget', retryAfterSeconds: 4 } : null)
		});
		const out: Record<string, unknown> = { openMs: waiting.openMs, state: waiting.playback.state };
		const next = await support.session(engine, { seconds: 25, engine: waiting.engine });
		out.nextOpenMs = next.openMs;
		out.waitingAfter = waiting.playback.state;
		await wait(4500);
		out.attempts = waiting.source.log.filter((l: any) => l.n === 0).length;
		out.nextState = next.playback.state;
		out.nextHasInfo = await until(() => next.playback.bufferedUntilMs() > 0, 3000);
		next.engine.dispose();
		return out;
	});
	const x = r as any;
	expect(x.openMs).toBeLessThan(1500);
	expect(x.state).toBe('buffering');
	expect(x.nextOpenMs).toBeLessThan(1500);
	expect(x.waitingAfter).toBe('idle');
	expect(x.attempts).toBe(1);
	expect(x.nextState).not.toBe('error');
	expect(x.nextHasInfo).toBe(true);
});

test('a first-piece budget refusal recovers at Retry-After and then plays', async ({ page }) => {
	await loadRealtime(page);
	const r = await page.evaluate(async () => {
		const { support, engine } = window as Win;
		const { rms, until } = support;
		const h = await support.session(engine, {
			seconds: 25,
			script: (n: number, attempt: number) => (n === 0 && attempt === 1 ? { kind: 'budget', retryAfterSeconds: 1 } : null)
		});
		const out: Record<string, unknown> = { openMs: h.openMs, state: h.playback.state };
		await h.playback.play();
		const m = h.cap.mark();
		await until(() => h.cap.left(m).length > h.sampleRate, 3000);
		out.state2 = h.playback.state;
		out.attempts = h.source.log.filter((l: any) => l.n === 0).length;
		out.rms = rms(h.cap.left(m));
		h.engine.dispose();
		return out;
	});
	const x = r as any;
	expect(x.openMs).toBeLessThan(1000);
	expect(x.state).toBe('buffering');
	expect(x.state2).toBe('playing');
	expect(x.attempts).toBe(2);
	expect(x.rms).toBeGreaterThan(0.1);
});

test('a seek and a play during a first-piece budget wait resolve at Retry-After and land at the target', async ({ page }) => {
	await loadRealtime(page);
	const r = await page.evaluate(async () => {
		const { support, engine } = window as Win;
		const { until, wait } = support;
		const h = await support.session(engine, {
			seconds: 25,
			script: (n: number, attempt: number) => (n === 0 && attempt === 1 ? { kind: 'budget', retryAfterSeconds: 1 } : null)
		});
		const settled = (promise: Promise<void>) =>
			Promise.race([promise.then(() => 'resolved', (e: any) => 'rejected:' + e?.code), wait(6000).then(() => 'pending')]);
		const seeking = settled(h.playback.seek(5000));
		const playing = settled(h.playback.play());
		const out: Record<string, unknown> = { seek: await seeking, play: await playing };
		await until(() => h.playback.state === 'playing', 3000);
		out.state = h.playback.state;
		out.position = h.playback.positionMs();
		out.attempts = h.source.log.filter((l: any) => l.n === 0).length;
		h.engine.dispose();
		return out;
	});
	const x = r as any;
	expect(x.seek).toBe('resolved');
	expect(x.play).toBe('resolved');
	expect(x.state).toBe('playing');
	expect(x.position).toBeGreaterThan(4800);
	expect(x.position).toBeLessThan(8000);
	expect(x.attempts).toBe(2);
});

test('the context suspends when a play is paused, ended or closed, and plays and seeks again', async ({ page }) => {
	await loadRealtime(page);
	const r = await page.evaluate(async () => {
		const { support, engine } = window as Win;
		const { rms, frequency, wait, until } = support;
		const h = await support.session(engine, { seconds: 12 });
		const { playback, cap } = h;
		const context = h.engine.context;
		const settled = async (state: string) => until(() => context.state === state, 2500);
		const heard = async () => {
			const m = cap.mark();
			await wait(700);
			const seg = cap.left(m);
			return { rms: rms(seg), hz: frequency(seg.subarray(h.sampleRate * 0.2), h.sampleRate) };
		};
		const out: Record<string, unknown> = {};
		await playback.play();
		out.playingState = context.state;

		playback.pause();
		out.suspendedAfterPause = await settled('suspended');
		await playback.play();
		out.resumed = { state: context.state, ...(await heard()) };

		playback.pause();
		await settled('suspended');
		const asked = performance.now();
		await playback.seek(7_000);
		out.seekWhilePaused = { ms: performance.now() - asked, pos: playback.positionMs(), state: playback.state };
		out.suspendedAfterSeek = await settled('suspended');
		await playback.play();
		out.afterSeek = { ...(await heard()), pos: playback.positionMs() };

		await playback.seek(11_000);
		out.ended = await until(() => playback.state === 'ended', 4000);
		out.suspendedAfterEnd = await settled('suspended');
		await playback.play();
		out.replay = { pos: playback.positionMs(), state: playback.state, ...(await heard()) };

		playback.close();
		out.suspendedAfterClose = await settled('suspended');
		const next = await support.session(engine, { seconds: 12, engine: h.engine });
		await next.playback.play();
		out.nextPlay = { state: context.state, ...(await heard()) };
		h.engine.dispose();
		return out;
	});
	const x = r as any;
	expect(x.playingState).toBe('running');
	expect(x.suspendedAfterPause).toBe(true);
	expect(x.resumed.state).toBe('running');
	expect(x.suspendedAfterSeek).toBe(true);
	expect(x.seekWhilePaused.ms).toBeLessThan(3000);
	expect(x.seekWhilePaused.state).toBe('paused');
	expect(Math.abs(x.seekWhilePaused.pos - 7000)).toBeLessThan(500);
	expect(x.afterSeek.pos).toBeGreaterThan(7_000);
	expect(x.ended).toBe(true);
	expect(x.suspendedAfterEnd).toBe(true);
	expect(x.replay.state).toBe('playing');
	expect(x.replay.pos).toBeLessThan(3000);
	expect(x.suspendedAfterClose).toBe(true);
	expect(x.nextPlay.state).toBe('running');
	for (const heard of [x.resumed, x.afterSeek, x.replay, x.nextPlay]) {
		expect(heard.rms).toBeGreaterThan(0.1);
		expect(Math.abs(heard.hz - 440)).toBeLessThan(6);
	}
});

test('a superseded play stops with an error', async ({ page }) => {
	await loadRealtime(page);
	const r = await page.evaluate(async () => {
		const { support, engine } = window as Win;
		const h = await support.session(engine, { seconds: 25, script: (n: number) => (n === 2 ? { kind: 'superseded' } : null) });
		await h.playback.play();
		await h.playback.seek(22_000);
		const playAgain = await h.playback.play().then(() => 'resolved', (e: any) => e.code);
		const out = { state: h.playback.state, errors: h.events.filter((e: any) => e.type === 'error').map((e: any) => e.detail), playAgain };
		h.engine.dispose();
		return out;
	});
	expect((r as any).state).toBe('error');
	expect((r as any).errors).toEqual(['superseded']);
	expect((r as any).playAgain).toBe('superseded');
});

test('plays follow each other on one engine, and an old play closing late leaves the new one alone', async ({ page }) => {
	await loadRealtime(page);
	const r = await page.evaluate(async () => {
		const { support, engine } = window as Win;
		const { rms, frequency, wait } = support;
		const tone = async (h: Win) => {
			const m = h.cap.mark();
			await wait(800);
			const heard = h.cap.left(m);
			return { rms: rms(heard), hz: frequency(heard.subarray(h.sampleRate * 0.2), h.sampleRate), state: h.playback.state };
		};
		const out: Record<string, unknown> = {};
		const first = await support.session(engine, { seconds: 25 });
		await first.playback.play();
		out.first = await tone(first);

		const second = await support.session(engine, { seconds: 25, engine: first.engine });
		await second.playback.play();
		out.second = await tone(second);
		out.firstAfterSecond = first.playback.state;

		first.playback.close();
		out.afterLateClose = await tone(second);
		out.positionAfterLateClose = second.playback.positionMs();

		const third = await support.session(engine, { seconds: 25, engine: first.engine, beforeOpen: () => second.playback.close() });
		await third.playback.play();
		out.third = await tone(third);

		const fourth = await support.session(engine, { seconds: 25, engine: first.engine, playId: third.play });
		await fourth.playback.play();
		third.playback.close();
		out.renewed = await tone(fourth);

		const fifth = await support.session(engine, { seconds: 25, engine: first.engine, script: (n: number) => (n === 2 ? { kind: 'superseded' } : null) });
		await fifth.playback.play();
		await fifth.playback.seek(22_000);
		out.superseded = fifth.playback.state;
		const sixth = await support.session(engine, { seconds: 25, engine: first.engine });
		await sixth.playback.play();
		out.retry = await tone(sixth);
		first.engine.dispose();
		return out;
	});
	const x = r as any;
	for (const heard of [x.first, x.second, x.afterLateClose, x.third, x.renewed, x.retry]) {
		expect(heard.state).toBe('playing');
		expect(heard.rms).toBeGreaterThan(0.1);
		expect(Math.abs(heard.hz - 440)).toBeLessThan(6);
	}
	expect(x.firstAfterSecond).toBe('idle');
	expect(x.positionAfterLateClose).toBeGreaterThan(1000);
	expect(x.superseded).toBe('error');
});

test('a second seek while the read-ahead is still being fetched ends playing at its own target', async ({ page }) => {
	await loadRealtime(page);
	const r = await page.evaluate(async () => {
		const { support, engine } = window as Win;
		const { rms, frequency, wait, until } = support;
		const h = await support.session(engine, { seconds: 25, delayMs: (n: number) => (n === 2 ? 2500 : 0) });
		const { playback, source, cap } = h;
		await playback.play();
		await playback.seek(16_000);
		const readAhead = await until(() => source.log.some((l: any) => l.n === 2), 3000);
		await playback.seek(3_000);
		const landed = playback.positionMs();
		const m = cap.mark();
		await wait(1500);
		const heard = cap.left(m);
		const out = {
			readAhead,
			landed,
			pos: playback.positionMs(),
			state: playback.state,
			rms: rms(heard),
			hz: frequency(heard.subarray(h.sampleRate * 0.2), h.sampleRate),
			fetched: source.log.map((l: any) => l.n)
		};
		h.engine.dispose();
		return out;
	});
	const x = r as any;
	expect(x.readAhead).toBe(true);
	expect(x.landed).toBeGreaterThan(2_500);
	expect(x.landed).toBeLessThan(4_000);
	expect(x.state).toBe('playing');
	expect(x.pos).toBeGreaterThan(4_000);
	expect(x.pos).toBeLessThan(6_500);
	expect(x.rms).toBeGreaterThan(0.1);
	expect(Math.abs(x.hz - 440)).toBeLessThan(6);
	expect(x.fetched.filter((n: number) => n === 2)).toHaveLength(1);
});

test('a crashed worklet fails its play and every later call fast, and a fresh engine plays', async ({ page }) => {
	await load(page);
	const r = await page.evaluate(async () => {
		const { support, engine } = window as Win;
		const h = await support.session(engine, { seconds: 8 });
		const crashed = new Promise((resolve) => h.playback.addEventListener('error', (e: any) => resolve(e.detail)));
		h.engine.node.port.postMessage({ type: 'open', id: 999, session: 999, playId: null, trackId: null, serverPub: null, durationMs: 1 });
		const first = await Promise.race([crashed, support.wait(3000).then(() => 'hung')]);
		const asked = performance.now();
		const begin = await Promise.race([h.engine.begin().then(() => 'resolved', (e: any) => e.code), support.wait(3000).then(() => 'hung')]);
		const out: Record<string, unknown> = { first, state: h.playback.state, begin, beginMs: performance.now() - asked };
		h.engine.dispose();
		const fresh = await support.session(engine, { seconds: 8 });
		out.fresh = fresh.playback.state;
		fresh.engine.dispose();
		return out;
	});
	const x = r as any;
	expect(x.first).toBe('worklet_failed');
	expect(x.state).toBe('error');
	expect(x.begin).toBe('worklet_failed');
	expect(x.beginMs).toBeLessThan(1000);
	expect(x.fresh).toMatch(/loading|paused/);
});

test('a missing first piece is unavailable, a foreign protocol and a three-channel stream are unsupported', async ({ page }) => {
	await load(page);
	const r = await page.evaluate(async () => {
		const { support, engine } = window as Win;
		const codes: Record<string, string> = {};
		try {
			await support.session(engine, { seconds: 5, script: () => ({ kind: 'not_found' }) });
		} catch (e: any) {
			codes.missing = e.code;
		}
		try {
			await support.session(engine, { seconds: 5, protocol: 1 });
		} catch (e: any) {
			codes.protocol = e.code;
		}
		try {
			await support.session(engine, { seconds: 5, channels: 3 });
		} catch (e: any) {
			codes.channels = e.code;
		}
		return codes;
	});
	expect(r).toEqual({ missing: 'unavailable', protocol: 'unsupported', channels: 'unsupported' });
});

test('plays 96 kHz 24-bit through the context rate', async ({ page }) => {
	await loadRealtime(page);
	const r = await page.evaluate(async () => {
		const { support, engine } = window as Win;
		const { rms, frequency, wait } = support;
		const h = await support.session(engine, { seconds: 4, rate: 96_000, bits: 24 });
		await h.playback.play();
		const m = h.cap.mark();
		await wait(1800);
		const seg = h.cap.left(m);
		const out = { rms: rms(seg), hz: frequency(seg.subarray(h.sampleRate * 0.4), h.sampleRate), pos: h.playback.positionMs(), rate: h.sampleRate };
		h.engine.dispose();
		return out;
	});
	const x = r as any;
	expect(x.rms).toBeGreaterThan(0.1);
	expect(Math.abs(x.hz - 440)).toBeLessThan(6);
	expect(x.pos).toBeGreaterThan(1200);
});

test('decodes and renders a sealed piece offline, with no audio device', async ({ page }) => {
	await load(page);
	const r = await page.evaluate(async () => {
		const { support, engine } = window as Win;
		const { rms, frequency, longestSilence } = support;
		const run = await support.offlineOnce(engine, { seconds: 8 });
		const slice = (samples: Float32Array, from: number, to: number) => samples.subarray(Math.floor(from * run.rate), Math.floor(to * run.rate));
		const left = slice(run.left, 0.5, 7.5);
		return {
			rms: rms(left),
			hzLeft: frequency(left, run.rate),
			hzRight: frequency(slice(run.right, 0.5, 7.5), run.rate),
			silence: longestSilence(slice(run.left, 0.3, 7.5)),
			after: rms(slice(run.left, 8.2, 8.9)),
			ended: run.events.some((e: any) => e.type === 'ended'),
			pos: run.playback.positionMs(),
			fetched: run.source.log.map((l: any) => l.n),
			transport: run.engine?.transport
		};
	});
	const x = r as any;
	expect(x.rms).toBeGreaterThan(0.3);
	expect(Math.abs(x.hzLeft - 440)).toBeLessThan(2);
	expect(Math.abs(x.hzRight - 880)).toBeLessThan(4);
	expect(x.silence).toBeLessThan(10);
	expect(x.after).toBe(0);
	expect(x.ended).toBe(true);
	expect(x.pos).toBe(8000);
	expect(x.fetched).toEqual([0]);
});

test('keeps the working engine when autoplay blocks a replacement', async ({ page }) => {
	await loadRealtime(page);
	await page.route('**/player-engine/current.json', (route) => route.fulfill({ status: 404 }));
	await page.evaluate(async () => {
		const w = window as Win;
		w.session = await w.support.session(w.engine);
		await w.session.playback.play();
		w.session.playback.close();
	});
	await page.unroute('**/player-engine/current.json');
	const kept = await page.evaluate(async () => {
		const { session: h } = window as Win;
		const original = window.AudioContext;
		window.AudioContext = class extends original {
			get state(): AudioContextState { return 'suspended'; }
			resume() { return Promise.reject(new DOMException('blocked', 'NotAllowedError')); }
		};
		const next = await h.engine.forNextTrack();
		const stillRunning = next === h.engine && next.context.state === 'running';
		h.engine.dispose();
		return stillRunning;
	});
	expect(kept).toBe(true);
});

for (const [before, after] of [[2, 3], [3, 2]] as const) {
	test(`active playback v${before} to v${after} with renewal and next track`, async ({ page, browserName }) => {
		await loadRealtime(page);
		const path = '**/player-engine/current.json';
		const legacy = (route: import('@playwright/test').Route) => route.fulfill({ status: 404 });
		if (before === 2) await page.route(path, legacy);
		await page.evaluate(async () => {
			const w = window as Win;
			const h = w.session = await w.support.session(w.engine, { seconds: 25 });
			await h.playback.play();
			await w.support.until(() => h.playback.positionMs() >= 500);
			w.mark = h.cap.mark();
		});
		if (after === 2) await page.route(path, legacy);
		else await page.unroute(path, legacy);
		const result = await page.evaluate(async () => {
			const { session: h, mark, support, engine } = window as Win;
			const previousRequests = h.source.log.length;
			await support.until(() => h.playback.positionMs() >= 21500, 26000);
			const fetched = h.source.log.slice(previousRequests).map(({ n }: { n: number }) => n);
			const samples = h.cap.left(mark);
			const pos = h.playback.positionMs();
			const renewed = await support.session(engine, { engine: h.engine, playId: h.play });
			await renewed.playback.play();
			await support.until(() => renewed.playback.positionMs() > 700);
			const renewal = { protocol: renewed.engine.protocol, rms: support.rms(renewed.cap.left()) };
			renewed.playback.close();
			return { before: h.engine.protocol, renewal, pos, fetched,
				samples: samples.length, rms: support.rms(samples), silence: support.longestSilence(samples) };
		});
		// WebKit requires a fresh gesture to unlock a new AudioContext.
		if (browserName === 'webkit') await page.mouse.click(10, 10);
		const replacement = await page.evaluate(async () => {
			const { session: h, support, engine } = window as Win;
			const next = await h.engine.forNextTrack();
			if (next !== h.engine) h.engine.dispose();
			const track = await support.session(engine, { engine: next, track: 'track-2' });
			await track.playback.play();
			await support.until(() => track.playback.positionMs() > 700);
			const rms = support.rms(track.cap.left());
			next.dispose();
			return { protocol: next.protocol, rms };
		});
		console.log(JSON.stringify({ ...result, replacement }));
		expect(result.before).toBe(before);
		expect(result.pos).toBeGreaterThanOrEqual(21500);
		expect(result.fetched).toContain(2);
		expect(result.samples).toBeGreaterThan(800000);
		expect(result.rms).toBeGreaterThan(0.1);
		expect(result.silence).toBeLessThan(128);
		expect(result.renewal.protocol).toBe(before);
		expect(replacement.protocol).toBe(after);
		expect(result.renewal.rms).toBeGreaterThan(0.1);
		expect(replacement.rms).toBeGreaterThan(0.1);
	});
}
