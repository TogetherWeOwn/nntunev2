import { readFileSync } from 'node:fs';

const [before, after] = process.argv.slice(2).map(path => JSON.parse(readFileSync(path)));
const removed = (was, is) => `${(100 * (1 - is / was)).toFixed(1)}%`;
const gets = ({ getsMedia, getsPage }) => getsMedia + getsPage;
const mb = bytes => (bytes / 1e6).toFixed(1);
const problems = [];

for (const [group, runs] of Object.entries(before)) {
	const total = [0, 0];
	console.log(`\n| ${group} | Repeated reads | Removed | Repeated MB | Storage GETs | MB read | Sound |\n|---|---|---|---|---|---|---|`);
	for (const [name, was] of Object.entries(runs)) {
		const is = after[group][name];
		total[0] += was.reads.repeats;
		total[1] += is.reads.repeats;
		const good = [was, is].every(({ plays }) => plays.every(play => play.sameBytes && !play.wrongSamples && !play.unplayedSamples && !play.stalls))
			&& was.plays.every((play, i) => play.bytesSha === is.plays[i].bytesSha && play.soundSha === is.plays[i].soundSha);
		if (!good) problems.push(`${name}: the audio differs`);
		const pair = read => `${read(was.reads)} → ${read(is.reads)}`;
		console.log(`| ${name} | ${pair(reads => reads.repeats)} | ${removed(was.reads.repeats, is.reads.repeats)} | ${pair(reads => mb(reads.repeatBytes))} | ${pair(gets)} | ${pair(reads => mb(reads.bytes))} | ${good ? 'same' : 'DIFFERENT'} |`);
	}
	console.log(`\n${group}: ${total[0]} → ${total[1]} repeated reads, ${removed(...total)} removed`);
	if (group === 'uninterrupted' && total[1] > total[0] * 0.01) problems.push('fewer than 99% of the repeated reads are gone');
}
if (problems.length) {
	console.error(`\n${problems.join('\n')}`);
	process.exit(1);
}
