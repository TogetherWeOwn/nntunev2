export { default as SiteApi } from './api/worker/shim.mjs';
import web from './web/cloudflare/_worker.js';

export default {
    async fetch(request, env, ctx) {
        const path = new URL(request.url).pathname;
        if (path === '/__testsite/fixtures' && request.method === 'GET') {
            const fixtures = await Promise.all(['tone-a.flac', 'tone-b.flac'].map(async name => [name, (await env.TEST_AUDIO.head(name))?.size]));
            return Response.json(Object.fromEntries(fixtures));
        }
        const backend = ['/healthz', '/api/library', '/api/test-codes', '/api/test-accounts', '/api/ingest'].includes(path) || /^\/(v1|rest)\//.test(path);
        return backend ? ctx.exports.SiteApi.fetch(request) : web.fetch(request, env, ctx);
    },
};
