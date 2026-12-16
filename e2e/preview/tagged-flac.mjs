import { createHash } from 'node:crypto';
import { readFileSync } from 'node:fs';
import { mbid } from './catalogue-ids.mjs';

// Tagged copies of the two CC0 tones (fixtures/synthetic-flac/private-staging), made at walk time. Only the
// metadata blocks change; the audio frames are the tones' own bytes. Licence: docs/fixture-audio-licences.md.
const TONES = new URL('../../fixtures/synthetic-flac/private-staging/', import.meta.url);
const MANIFEST = { 'tone-a.flac': 'c935d3368a1f2f22ca87b8ccfa6b9facae070e6e07be1e16abff513835a5f259', 'tone-b.flac': '282e10c51971566914e576c6f562ab02226186bad3a591174ec1d4f35f732f37' };
const STREAMINFO = 0;
const SEEKTABLE = 3;
const VORBIS_COMMENT = 4;

export const sha256 = (data) => createHash('sha256').update(data).digest('hex');

export function tone(name) {
  const data = readFileSync(new URL(name, TONES));
  if (sha256(data) !== MANIFEST[name]) throw new Error(`${name} differs from its manifest`);
  return data;
}

function blocks(flac) {
  if (flac.subarray(0, 4).toString('latin1') !== 'fLaC') throw new Error('not a FLAC file');
  const found = [];
  let at = 4;
  for (let last = false; !last;) {
    const header = flac.readUInt32BE(at);
    last = (header >>> 31) === 1;
    const length = header & 0xffffff;
    found.push({ type: (header >>> 24) & 0x7f, body: flac.subarray(at + 4, at + 4 + length) });
    at += 4 + length;
  }
  return { found, frames: flac.subarray(at) };
}

const header = (type, length, last) => Buffer.from([(last ? 0x80 : 0) | type, (length >>> 16) & 0xff, (length >>> 8) & 0xff, length & 0xff]);

function comment(fields) {
  const parts = [];
  const le = (value) => { const out = Buffer.alloc(4); out.writeUInt32LE(value); return out; };
  const vendor = Buffer.from('nntune preview fixture');
  parts.push(le(vendor.length), vendor, le(fields.length));
  for (const [name, value] of fields) {
    const text = Buffer.from(`${name}=${value}`);
    parts.push(le(text.length), text);
  }
  return Buffer.concat(parts);
}

// Keeps the stream info and seek table, replaces every other metadata block with one Vorbis comment, and keeps the frames.
export function tagFlac(flac, fields) {
  const { found, frames } = blocks(flac);
  const kept = found.filter((block) => block.type === STREAMINFO || block.type === SEEKTABLE);
  const tags = comment(fields);
  const out = [Buffer.from('fLaC')];
  for (const block of kept) out.push(header(block.type, block.body.length, false), block.body);
  out.push(header(VORBIS_COMMENT, tags.length, true), tags, frames);
  return Buffer.concat(out);
}

// The Sample Duo EP "Small Hours" (small-hours-1 in site_catalogue.py): Creek, then Night Shift. Its source is the
// Preview Quartet's tone source, which has nothing for this EP, so the request waits for the owner's upload.
const ALBUM = { release: 'small-hours-1', title: 'Small Hours', artist: 'Sample Duo', tracks: [
  { recording: 'creek', title: 'Creek', source: 'tone-a.flac' },
  { recording: 'night-shift', title: 'Night Shift', source: 'tone-b.flac' },
] };

export function smallHours() {
  const release = mbid('release', ALBUM.release);
  const make = (index, albumId) => {
    const track = ALBUM.tracks[index];
    const buffer = tagFlac(tone(track.source), [
      ['TITLE', track.title], ['ARTIST', ALBUM.artist], ['ALBUM', ALBUM.title],
      ['MUSICBRAINZ_ALBUMID', albumId], ['MUSICBRAINZ_TRACKID', mbid('recording', track.recording)],
      ['TRACKNUMBER', String(index + 1)], ['DISCNUMBER', '1'],
    ]);
    return { name: `${String(index + 1).padStart(2, '0')}-${track.recording}.flac`, mimeType: 'audio/flac', buffer, sha256: sha256(buffer),
      recording: mbid('recording', track.recording), title: track.title };
  };
  return {
    release, title: ALBUM.title, group: mbid('group', 'small-hours'),
    files: ALBUM.tracks.map((_, index) => make(index, release)),
    // Position 1, tagged for another edition's release: the owner's upload must refuse it.
    wrongEdition: { ...make(0, mbid('release', 'paper-boats-1')), name: 'wrong-edition-01-creek.flac' },
  };
}

// The tones the music source delivers for the Low Tide single, with the digests the walk compares served bytes to.
export const singleTones = () => ({ edit: sha256(tone('tone-b.flac')), low: sha256(tone('tone-a.flac')) });
