import { execFileSync } from 'node:child_process';
import { createECDH } from 'node:crypto';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { TRACKS, loadTrack, random } from './fixtures.mjs';
import { Server } from './server.mjs';

const [binary, cache = join(tmpdir(), 'nntune-experiment-2')] = process.argv.slice(2);
const ask = [];
const mine = [];
for (const spec of TRACKS) {
	const track = loadTrack(spec, cache);
	const server = new Server(track, 'play-1');
	server.agree(createECDH('prime256v1').generateKeys('hex'));
	const indices = (base, ms) => Array.from({ length: Math.ceil(track.durationMs / ms) + 2 }, (_, n) => base + n);
	for (const n of [...indices(0, 10_000), ...indices(500_000, 2_000)]) {
		ask.push(`piece ${track.file.length} ${track.durationMs} ${n}`);
		server.bucket = { ms: 60_000, at: 0 };
		const piece = server.piece(n, 0);
		mine.push(piece.kind === 'piece' ? [piece.start, piece.end, server.costMs(piece.end - piece.start), piece.sealed.length, piece.stored].join(' ') : 'none');
	}
}
const next = random(7);
const server = new Server({ file: Buffer.alloc(1), durationMs: 1 }, 'play-1');
let now = 0;
const steps = Array.from({ length: 500 }, () => [(now += Math.floor(next() * 4000)), 1 + Math.floor(next() * 11_000)]);
steps.push([now - 1000, 60_001], [now, 60_001], [now + 60_000, 60_001]);
ask.push(`clock ${steps.map((step) => step.join(':')).join(' ')}`);
mine.push(steps.map(([at, cost]) => server.admit(at, cost)).join(' '));

const real = execFileSync(binary, { input: ask.join('\n'), encoding: 'utf8' }).trim().split('\n');
const differ = mine.filter((line, i) => line !== real[i]);
console.log(`${mine.length} comparisons, ${differ.length} differ`);
if (differ.length || real.length !== mine.length) {
	console.log(mine.findIndex((line, i) => line !== real[i]), differ[0], '!==', real[mine.indexOf(differ[0])]);
	process.exit(1);
}
