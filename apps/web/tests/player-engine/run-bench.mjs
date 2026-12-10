// Cost numbers for the protected player engine, in headless Chromium:
//   node tests/player-engine/run-bench.mjs
// Needs ffmpeg for the fixtures. It makes 60 s FLAC tracks in a private temp directory, serves
// them with the committed artifact, and prints process() timing and time to first sound.
import { spawn, spawnSync } from 'node:child_process';
import { mkdtempSync, readFileSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { fileURLToPath } from 'node:url';
import { chromium } from '@playwright/test';

const appRoot = fileURLToPath(new URL('../..', import.meta.url));
const dir = mkdtempSync(join(tmpdir(), 'nntune-engine-bench-'));
const port = 4184;

// Pink noise over two tones: FLAC cannot squeeze it much, so the bitrate is closer to a busy
// mix than to a pure sine.
function track(name, rate, bits) {
	const source = `anoisesrc=color=pink:amplitude=0.25:sample_rate=${rate}:duration=60[n];sine=frequency=440:sample_rate=${rate}:duration=60[a];sine=frequency=1320:sample_rate=${rate}:duration=60[b];[n][a][b]amix=inputs=3:normalize=0,aformat=channel_layouts=stereo`;
	const format = bits === 24 ? ['-sample_fmt', 's32', '-bits_per_raw_sample', '24'] : ['-sample_fmt', 's16'];
	const made = spawnSync('ffmpeg', ['-v', 'error', '-y', '-filter_complex', source, '-c:a', 'flac', ...format, join(dir, name)], { stdio: 'inherit' });
	if (made.status !== 0) throw new Error('ffmpeg failed');
}
track('cd.flac', 44_100, 16);
track('hires.flac', 96_000, 24);

// The glue is the front of the worklet file, before the processor class.
const manifest = JSON.parse(readFileSync(join(appRoot, 'static/player-engine/manifest.json'), 'utf8'));
const worklet = readFileSync(join(appRoot, 'static/player-engine', manifest.worklet), 'utf8');
writeFileSync(join(dir, 'glue.mjs'), `${worklet.slice(0, worklet.indexOf('const STATE ='))}\nexport { initSync, Engine };\n`);

const server = spawn('node', ['tests/player-engine/serve.mjs'], {
	cwd: appRoot,
	env: { ...process.env, PLAYER_ENGINE_TEST_PORT: String(port), PLAYER_ENGINE_BENCH_DIR: dir },
	stdio: 'ignore'
});
const stop = () => {
	server.kill('SIGTERM');
	rmSync(dir, { recursive: true, force: true });
};
process.on('exit', stop);

try {
	for (let tries = 0; tries < 100; tries++) {
		const up = await fetch(`http://127.0.0.1:${port}/`).then(() => true, () => false);
		if (up) break;
		await new Promise((r) => setTimeout(r, 200));
	}
	const browser = await chromium.launch({ args: ['--autoplay-policy=no-user-gesture-required'] });
	const page = await browser.newPage();
	page.on('pageerror', (e) => console.error('pageerror', e.message));
	await page.goto(`http://127.0.0.1:${port}/`);
	await page.waitForFunction(() => window.ready === true);
	await page.mouse.click(10, 10);
	console.log('browser', browser.version());
	for (const [label, url, outRate] of [
		['44.1 kHz 16-bit stereo, output 44.1k', '/bench/cd.flac', 44_100],
		['44.1 kHz 16-bit stereo, output 48k', '/bench/cd.flac', 48_000],
		['96 kHz 24-bit stereo, output 48k', '/bench/hires.flac', 48_000]
	]) {
		const result = await page.evaluate(async ({ url, outRate }) => (await import('/bench.mjs')).processTiming({ url, seconds: 60, outRate }), { url, outRate });
		console.log(label, JSON.stringify({ ...result, bitrateKbps: Math.round((result.fileBytes * 8) / 60 / 1000) }));
	}
	const first = await page.evaluate(async () => (await import('/bench.mjs')).firstSample(window.engine));
	console.log('first sample', JSON.stringify(first));
	await browser.close();
} finally {
	stop();
}
