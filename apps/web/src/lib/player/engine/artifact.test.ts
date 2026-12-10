import { createHash } from 'node:crypto';
import { readFileSync } from 'node:fs';
import { describe, expect, it } from 'vitest';

import { CACHE_BYTES, CACHE_PIECES, PieceCache } from './pieceCache.js';

const dir = new URL('../../../../static/player-engine/', import.meta.url);
const read = (name: string) => readFileSync(new URL(name, dir));
const text = (name: string) => readFileSync(new URL(name, dir), 'utf8');
const manifest = JSON.parse(text('manifest.json')) as {
	wasm: string;
	worklet: string;
	protocol: number;
	sha256: string;
	workletSha256: string;
};
const sha256 = (bytes: Uint8Array | string) => createHash('sha256').update(bytes).digest('hex');

describe('the committed engine artifact', () => {
	it('is the file the manifest names, byte for byte', () => {
		const wasm = read(manifest.wasm);
		expect(sha256(wasm)).toBe(manifest.sha256);
		expect(manifest.wasm).toBe(`engine.${manifest.sha256.slice(0, 8)}.wasm`);
		const worklet = read(manifest.worklet);
		expect(sha256(worklet)).toBe(manifest.workletSha256);
		expect(manifest.worklet).toBe(`engine.worklet.${manifest.workletSha256.slice(0, 8)}.js`);
	});

	it('speaks the protocol version the piece crate has now', () => {
		const lib = readFileSync(new URL('../../../../../../crates/nntune-piece/src/lib.rs', import.meta.url), 'utf8');
		const version = /PROTOCOL_VERSION: u8 = (\d+);/.exec(lib)?.[1];
		expect(manifest.protocol).toBe(Number(version));
	});

	it('exports exactly what the worklet reaches', () => {
		const exported = WebAssembly.Module.exports(new WebAssembly.Module(read(manifest.wasm))).map((e) => e.name);
		const source = text(manifest.worklet);
		const reached = new Set([...source.matchAll(/\bwasm\.([A-Za-z0-9_$]+)/g)].map((m) => m[1]));
		// Memory, and the two hooks wasm-bindgen exports for `panic = "abort"`; nothing else is exported.
		for (const name of ['memory', '__abort_handler', '__instance_terminated']) reached.add(name);
		expect(exported.sort()).toEqual([...reached].sort());
	});

	it('only calls Engine methods the glue defines', () => {
		const source = text(manifest.worklet);
		const glue = /class Engine \{([\s\S]*?)\n\}\n/.exec(source)?.[1] ?? '';
		const methods = new Set([...glue.matchAll(/^\t?\s{4}(?:static )?([a-z_]+)\(/gm)].map((m) => m[1]));
		const processor = source.slice(source.indexOf('class NntuneEngineProcessor'));
		const called = [...processor.matchAll(/\b(?:engine|e)\.([a-z_]+)\(/g), ...processor.matchAll(/\bEngine\.([a-z_]+)\(/g)].map((m) => m[1]);
		expect(called.length).toBeGreaterThan(10);
		for (const name of called) expect(methods, name).toContain(name);
	});

	it('needs no TextDecoder at load', () => {
		const source = text(manifest.worklet);
		const prelude = source.indexOf("typeof TextDecoder === 'undefined'");
		const decoder = source.indexOf('new TextDecoder');
		expect(prelude).toBeGreaterThanOrEqual(0);
		expect(prelude).toBeLessThan(decoder);
	});
});

describe('PieceCache', () => {
	const piece = (bytes: number) => new ArrayBuffer(bytes);

	it('keeps the last six pieces', () => {
		const cache = new PieceCache();
		for (let n = 0; n < CACHE_PIECES + 3; n++) cache.put(n, piece(10));
		expect([0, 1, 2].map((n) => cache.has(n))).toEqual([false, false, false]);
		expect([3, 4, 5, 6, 7, 8].every((n) => cache.has(n))).toBe(true);
	});

	it('is capped by bytes as well', () => {
		const cache = new PieceCache();
		cache.put(0, piece(CACHE_BYTES / 2));
		cache.put(1, piece(CACHE_BYTES / 2));
		cache.put(2, piece(1));
		expect([cache.has(0), cache.has(1), cache.has(2)]).toEqual([false, true, true]);
	});

	it('hands out a copy, since a transferred buffer is detached', () => {
		const cache = new PieceCache();
		cache.put(4, new Uint8Array([1, 2, 3]).buffer);
		const first = cache.get(4);
		structuredClone(first, { transfer: [first as ArrayBuffer] });
		expect(new Uint8Array(cache.get(4) ?? new ArrayBuffer(0))).toEqual(new Uint8Array([1, 2, 3]));
	});

	it('refreshes a piece that is read', () => {
		const cache = new PieceCache();
		for (let n = 0; n < CACHE_PIECES; n++) cache.put(n, piece(1));
		cache.get(0);
		cache.put(99, piece(1));
		expect([cache.has(0), cache.has(1)]).toEqual([true, false]);
	});
});
