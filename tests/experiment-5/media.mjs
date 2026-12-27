import { execFileSync } from 'node:child_process';
import { rmSync, writeFileSync } from 'node:fs';
import { tracks } from './tracks.mjs';

const [dir] = process.argv.slice(2);
for (const [i, [name, { file }]] of Object.entries(tracks).entries()) {
	const flac = `${dir}/${name}.flac`;
	writeFileSync(flac, file);
	execFileSync(process.env.EXPERIMENT_MEDIA, [flac, `${dir}/${name}`, String(20 + i)]);
	rmSync(flac);
}
