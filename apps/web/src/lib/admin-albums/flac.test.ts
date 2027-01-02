import { readFileSync } from 'node:fs';
import { describe, expect, it } from 'vitest';
import { readFlac } from './flac.js';

const RELEASE = '0f2b8e5c-1c2d-4e3f-9a8b-7c6d5e4f3a21';
// The CC0 tone (fixtures/synthetic-flac), an FFmpeg encode, and the SHA-256 of the samples `flac -d` decodes from it.
const TONE = readFileSync(new URL('../../../../../fixtures/synthetic-flac/private-staging/tone-a.flac', import.meta.url));
const TONE_AUDIO = {
	sha256: 'd53267b2b60f997a2290efda8df8407bc107969eae391fbb418d4d0aaeeca708',
	sample_rate: 44100, bits: 16, channels: 1, samples: 617400
};
const now = async () => {};

/** The tone with its STREAMINFO MD5 cleared and only these tags, as another tagger or encoder might leave it; `count` damages the block. */
function retagged(tags: (string | Uint8Array)[], count = tags.length): Blob {
	let at = 4;
	for (let last = false; !last; at += 4 + ((TONE[at + 1] << 16) | (TONE[at + 2] << 8) | TONE[at + 3])) last = TONE[at] >= 0x80;
	const info = TONE.slice(8, 42);
	info.fill(0, 18, 34);
	const text = new TextEncoder();
	const fields = tags.map((tag) => (typeof tag === 'string' ? text.encode(tag) : tag));
	const comment = new Uint8Array(8 + fields.reduce((n, f) => n + 4 + f.length, 0));
	const view = new DataView(comment.buffer);
	view.setUint32(4, count, true);
	let field = 8;
	for (const bytes of fields) {
		view.setUint32(field, bytes.length, true);
		comment.set(bytes, field + 4);
		field += 4 + bytes.length;
	}
	const header = (type: number, length: number) => new Uint8Array([type, length >> 16, (length >> 8) & 255, length & 255]);
	return new Blob([text.encode('fLaC'), header(0, 34), info, header(0x84, comment.length), comment, TONE.subarray(at)]);
}

describe('readFlac', () => {
	it('hashes the samples a reference decoder decodes, whatever the MD5 and tags say', async () => {
		await expect(readFlac(new Blob([TONE]), now)).resolves.toMatchObject({ audio: TONE_AUDIO });
		const tags = ['TITLE=Echo', `MUSICBRAINZ_ALBUMID=${RELEASE.toUpperCase()}`, 'discnumber=2', 'TRACKNUMBER=1/5', 'DISCNUMBER=1', 'ISRC=XX'];
		await expect(readFlac(retagged(tags), now)).resolves.toEqual({
			audio: TONE_AUDIO, comments: [['TITLE', 'Echo'], ['MUSICBRAINZ_ALBUMID', RELEASE.toUpperCase()], ['DISCNUMBER', '2'],
				['TRACKNUMBER', '1/5'], ['DISCNUMBER', '1'], ['ISRC', 'XX']]
		});
		const long = `DISCNUMBER=${'9'.repeat(4301)}`;
		await expect(readFlac(retagged([long, 'TITLE=\ufeffEcho=Two']), now)).resolves.toEqual({
			audio: TONE_AUDIO, comments: [['DISCNUMBER', '9'.repeat(4301)], ['TITLE', '\ufeffEcho=Two']]
		});
		await expect(readFlac(retagged([]), now)).resolves.toEqual({ audio: TONE_AUDIO, comments: [] });
	});

	it('reads no tags from a comment block that isn’t whole, and keeps the audio', async () => {
		const tags = ['DISCNUMBER=1', 'DISCNUMBER=2'];
		const damaged = [retagged(tags, 1), retagged(tags, 3), retagged(['DISCNUMBER:1']), retagged(['=1']),
			retagged([new Uint8Array([0x54, 0x3d, 0xff])]), retagged([new Uint8Array([0xc3, 0x3d, 0x31])])];
		for (const file of damaged) await expect(readFlac(file, now)).resolves.toEqual({ audio: TONE_AUDIO, comments: null });
	});

	it('has no audio for a damaged, cut or non-FLAC file', async () => {
		const flipped = TONE.slice();
		flipped[flipped.length >> 1] ^= 1;
		await expect(readFlac(new Blob([flipped]), now)).resolves.not.toHaveProperty('audio');
		await expect(readFlac(new Blob([TONE.subarray(0, TONE.length - 100)]), now)).resolves.not.toHaveProperty('audio');
		await expect(readFlac(new Blob(['RIFF....WAVE']), now)).resolves.toEqual({ comments: null });
	});
});
