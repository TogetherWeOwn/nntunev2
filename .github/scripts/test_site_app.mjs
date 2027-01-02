import { WorkerEntrypoint } from 'cloudflare:workers';
import SiteApi from './api/worker/shim.mjs';
import web from './web/cloudflare/_worker.js';

const LEASE = '/internal/v1/private-playback/lease';

export { SiteApi };

// Playback needs a listening cohort, and with one the API turns every other member away from the catalogue. So only the
// accounts of site_playback.py get this API, and a minted member keeps the one above.
export class SitePlayback extends SiteApi {
    constructor(ctx, env) {
        super(ctx, { ...env, ...JSON.parse(env.TEST_PLAYBACK) });
    }
}

const unbase64 = text => atob(text.replace(/-/g, '+').replace(/_/g, '/'));

// This only picks the API. The one it picks still verifies the session or the key.
function plays(request, env) {
    if (request.headers.get('Authorization')?.startsWith('Bearer ntk_')) return true;
    const claims = request.headers.get('Cookie')?.match(/(?:^|; )__Host-nntune-session=([\w-]+)\./)?.[1];
    try {
        return !!claims && JSON.parse(env.TEST_PLAYERS).includes(JSON.parse(unbase64(claims)).user_id);
    } catch {
        return false;
    }
}

// Stands in for the Stream Worker, which needs encrypted music storage that a preview does not have. The API still
// decides: it signs every grant, and each read asks it for a live lease as Stream does. This does not decrypt or meter.
export class SiteStream extends WorkerEntrypoint {
    async fetch(request) {
        const refused = () => new Response('Not found', { status: 404, headers: { 'cache-control': 'private, no-store' } });
        const bearer = request.headers.get('Authorization')?.match(/^Bearer (v4\.([\w-]+)\.[\w-]+)$/);
        if (request.method !== 'GET' || !bearer) return refused();
        const bytes = text => new TextEncoder().encode(text);
        const secret = JSON.parse(this.env.TEST_PLAYBACK).PRIVATE_PLAYBACK_CUSTODY_SECRET;
        const key = await crypto.subtle.importKey('raw', bytes(secret),
            { name: 'HMAC', hash: 'SHA-256' }, false, ['sign']);
        const mac = new Uint8Array(await crypto.subtle.sign('HMAC', key, bytes(`${LEASE}\n${bearer[1]}`))).toHex();
        const lease = await this.ctx.exports.SitePlayback.fetch(new Request(new URL(LEASE, request.url), {
            method: 'POST', headers: { Authorization: `PlaybackCustody ${mac}` }, body: bearer[1],
        }));
        if (lease.status !== 204) return refused();
        // The API has verified the grant, so its claims hold: user | track | play | epoch | expiry | SHA-256 of the audio.
        const [, track, , , , sha256] = unbase64(bearer[2]).split('|');
        const tone = JSON.parse(this.env.TEST_TONES)[sha256];
        if (!tone || new URL(request.url).pathname !== `/play/${track}`) return refused();
        const { size } = await this.env.TEST_AUDIO.head(tone);
        const range = request.headers.get('Range');
        const asked = range?.match(/^bytes=(\d+)-(\d*)$/);
        const offset = asked ? Number(asked[1]) : 0;
        const end = asked?.[2] ? Math.min(Number(asked[2]) + 1, size) : size;
        const headers = { 'accept-ranges': 'bytes', 'cache-control': 'private, no-store', 'content-type': 'audio/flac' };
        if ((range && !asked) || offset >= end) {
            return new Response(null, { status: 416, headers: { ...headers, 'content-range': `bytes */${size}` } });
        }
        const length = end - offset;
        const { body } = await this.env.TEST_AUDIO.get(tone, { range: { offset, length } });
        headers['x-nntune-relay-length'] = String(length);
        if (asked) headers['content-range'] = `bytes ${offset}-${end - 1}/${size}`;
        return new Response(body.pipeThrough(new FixedLengthStream(length)), { status: asked ? 206 : 200, headers });
    }
}

export default {
    async fetch(request, env, ctx) {
        const path = new URL(request.url).pathname;
        if (path === '/__testsite/fixtures' && request.method === 'GET') {
            const fixtures = await Promise.all(['tone-a.flac', 'tone-b.flac'].map(async name => [name, (await env.TEST_AUDIO.head(name))?.size]));
            return Response.json(Object.fromEntries(fixtures));
        }
        if (['/api/test-accounts', '/api/test-codes'].includes(path) && request.method === 'POST') {
            // Only the gateway can reach this Worker, so a request here already holds the site key.
            // The API still demands its bearer; the secret is added here so no person or log ever holds it.
            const minted = new Request(request);
            minted.headers.set('Authorization', `Bearer ${env.QA_AUTH_TOKEN}`);
            return ctx.exports.SiteApi.fetch(minted);
        }
        // A bot reads its audio here. In production that is the Stream Worker's own host.
        if (path.startsWith('/play/')) return ctx.exports.SiteStream.fetch(request);
        const backend = ['/healthz', '/api/library', '/api/test-codes', '/api/test-accounts', '/api/ingest'].includes(path) || /^\/(v1|rest)\//.test(path);
        const api = plays(request, env) ? ctx.exports.SitePlayback : ctx.exports.SiteApi;
        return backend ? api.fetch(request) : web.fetch(request, env, ctx);
    },
};
