import api from './api/shim.mjs';
import web from './web/_worker.js';

export default {
    async fetch(request, env, ctx) {
        const supplied = request.headers.get('X-NNTune-Test-Site-Key') ?? '';
        const expected = env.TEST_SITE_KEY;
        if (!expected || !/^[A-Za-z0-9_-]{43}$/.test(supplied) ||
            !crypto.subtle.timingSafeEqual(new TextEncoder().encode(supplied), new TextEncoder().encode(expected))) {
            return new Response('Not found', { status: 404 });
        }
        const path = new URL(request.url).pathname;
        if (path === '/__testsite/fixtures' && request.method === 'GET') {
            const names = ['tone-a.flac', 'tone-b.flac'];
            const objects = await Promise.all(names.map(name => env.TEST_AUDIO.head(name)));
            return Response.json(Object.fromEntries(names.map((name, i) => [name, objects[i]?.size])));
        }
        const clean = new Request(request);
        clean.headers.delete('X-NNTune-Test-Site-Key');
        const backend = path === '/healthz' || path === '/api/test-codes' || /^\/(v1|rest)\//.test(path);
        return (backend ? api : web).fetch(clean, env, ctx);
    },
};
