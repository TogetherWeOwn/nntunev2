import { createServer } from 'node:http';

const FIRST_BYTE_MS = 120;
const BYTES_PER_MS = 2500;
const LISTEN_MS = 10_000;
const RATE = 44100;
const BLOCK = 4096;
const SECONDS = 240;
const STEP = RATE / 100;

const crcTable = (bits, poly) => Uint16Array.from({ length: 256 }, (_, b) => {
	let crc = b << (bits - 8);
	for (let i = 0; i < 8; i++) crc = crc & (1 << (bits - 1)) ? (crc << 1) ^ poly : crc << 1;
	return crc & (2 ** bits - 1);
});
const [T8, T16] = [crcTable(8, 0x07), crcTable(16, 0x8005)];
const utf8 = (n) => (n < 0x80 ? [n] : n < 0x800 ? [0xc0 | (n >> 6), 0x80 | (n & 63)] : [0xe0 | (n >> 12), 0x80 | ((n >> 6) & 63), 0x80 | (n & 63)]);

function countingFlac(seekTable) {
	const total = RATE * SECONDS;
	const frames = [];
	let noise = 1;
	for (let at = 0; at < total; at += BLOCK) {
		const size = Math.min(BLOCK, total - at);
		const quiet = Math.floor((at * 6) / total) % 3 === 1;
		const head = [0xff, 0xf8, 0x79, 0x18, ...utf8(at / BLOCK), (size - 1) >> 8, (size - 1) & 255];
		head.push(head.reduce((crc, byte) => T8[crc ^ byte], 0));
		const frame = Buffer.alloc(head.length + 1 + size * 2 + (quiet ? 3 : 1 + size * 2) + 2);
		let p = frame.set(head) ?? head.length;
		frame[p++] = 2;
		for (let i = 0; i < size; i++, p += 2) frame.writeInt16BE(Math.floor((at + i) / STEP), p);
		if (quiet) p += 3;
		else {
			frame[p++] = 2;
			for (let i = 0; i < size; i++, p += 2) frame.writeInt16BE(((noise = (Math.imul(noise, 1103515245) + 12345) >>> 0) >>> 19) - 4096, p);
		}
		let crc = 0;
		for (let i = 0; i < p; i++) crc = ((crc << 8) & 0xffff) ^ T16[(crc >> 8) ^ frame[i]];
		frame.writeUInt16BE(crc, p);
		frames.push(frame);
	}
	const info = Buffer.alloc(38);
	info.set([seekTable ? 0 : 0x80, 0, 0, 34, BLOCK >> 8, 0, BLOCK >> 8, 0]);
	info.writeBigUInt64BE((BigInt(RATE) << 44n) | (1n << 41n) | (15n << 36n) | BigInt(total), 14);
	const points = [];
	if (seekTable) {
		let offset = 0;
		frames.forEach((frame, i) => {
			if (Math.floor((i * BLOCK) / (10 * RATE)) >= points.length) {
				const point = Buffer.alloc(18);
				point.writeBigUInt64BE(BigInt(i * BLOCK), 0);
				point.writeBigUInt64BE(BigInt(offset), 8);
				point.writeUInt16BE(BLOCK, 16);
				points.push(point);
			}
			offset += frame.length;
		});
		const length = points.length * 18;
		points.unshift(Buffer.from([0x83, length >> 16, (length >> 8) & 255, length & 255]));
	}
	return Buffer.concat([Buffer.from('fLaC'), info, ...points, ...frames]);
}

function serve(file) {
	const requests = [];
	const server = createServer((req, res) => {
		if (req.url === '/') return res.setHeader('content-type', 'text/html').end('<!doctype html><button>play</button><audio src="/song.flac" controls></audio>');
		if (req.url !== '/song.flac') return res.writeHead(404).end();
		const [, from = '0', to = ''] = /^bytes=(\d+)-(\d*)$/.exec(req.headers.range ?? '') ?? [];
		let at = Number(from);
		const end = to ? Math.min(file.length, Number(to) + 1) : file.length;
		const entry = { range: req.headers.range ?? null, sent: 0 };
		requests.push(entry);
		const begun = performance.now() + FIRST_BYTE_MS;
		let paid = 0;
		const timer = setInterval(() => {
			const due = Math.floor((performance.now() - begun) * BYTES_PER_MS);
			if (due <= 0) return;
			if (!res.headersSent) {
				res.writeHead(req.headers.range ? 206 : 200, { 'content-type': 'audio/flac', 'accept-ranges': 'bytes', 'content-length': end - at,
					...(req.headers.range && { 'content-range': `bytes ${at}-${end - 1}/${file.length}` }) });
			}
			if (res.writableNeedDrain) return void (paid = due);
			const bytes = Math.min(due - paid, 100_000, end - at);
			paid = due;
			res.write(file.subarray(at, at + bytes));
			at += bytes;
			entry.sent += bytes;
			if (at >= end) clearInterval(timer), res.end();
		}, 5);
		res.on('close', () => clearInterval(timer));
	});
	return new Promise((resolve) => server.listen(0, '127.0.0.1', () => resolve({ requests, url: `http://127.0.0.1:${server.address().port}/`, close: () => server.close() })));
}

async function landing(page, site, target) {
	const cdp = await page.context().newCDPSession(page);
	let received = 0;
	await cdp.send('Network.enable');
	cdp.on('Network.dataReceived', (event) => (received += event.dataLength));
	await page.goto(site.url);
	await page.evaluate(() => {
		const audio = document.querySelector('audio');
		const run = async () => {
			const context = new AudioContext({ sampleRate: 44100 });
			const tap = context.createScriptProcessor(1024, 2, 1);
			context.createMediaElementSource(audio).connect(tap).connect(context.destination);
			tap.onaudioprocess = (event) => (window.level = event.inputBuffer.getChannelData(0)[0] * 32768);
			await audio.play();
		};
		document.querySelector('button').onclick = () => (window.playing = run());
	});
	await page.click('button');
	await page.evaluate(() => window.playing);
	await page.waitForTimeout(1500);
	const [before, sentBefore, requestsBefore] = [received, site.requests.reduce((n, r) => n + r.sent, 0), site.requests.length];
	const landed = await page.evaluate(async (seconds) => {
		const audio = document.querySelector('audio');
		const started = performance.now();
		window.level = undefined;
		audio.currentTime = seconds;
		while (!(window.level / 100 > seconds - 1 && window.level / 100 < seconds + 1)) {
			if (performance.now() - started > 20_000) return { heard: window.level / 100, waitMs: null };
			await new Promise((resolve) => setTimeout(resolve, 5));
		}
		return { heard: window.level / 100, waitMs: performance.now() - started };
	}, target);
	const atLanding = received - before;
	await page.waitForTimeout(LISTEN_MS);
	return { target, ...landed, bytes: atLanding, tenSecondsLater: received - before,
		sentTenSecondsLater: site.requests.reduce((n, r) => n + r.sent, 0) - sentBefore,
		ranges: site.requests.slice(requestsBefore).map((entry) => `${entry.range} ${entry.sent}`) };
}

export async function measureDefaultPlayer(newPage, targets) {
	const results = [];
	for (const seekTable of [false, true]) {
		const file = countingFlac(seekTable);
		const site = await serve(file);
		try {
			for (const target of targets) {
				const page = await newPage();
				try {
					results.push({ seekTable, ...(await landing(page, site, target)) });
				} finally {
					await page.close();
				}
			}
		} finally {
			site.close();
		}
		results.push({ seekTable, fileBytes: file.length });
	}
	return results;
}
