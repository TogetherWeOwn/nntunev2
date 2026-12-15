import Api from './api/worker/shim.mjs';
import web from './web/cloudflare/_worker.js';

export { Api as SiteApi };

export default {
    async fetch(request, env, ctx) {
        const path = new URL(request.url).pathname;
        if (path === '/__testsite/fixtures' && request.method === 'GET') {
            const fixtures = await Promise.all(['tone-a.flac', 'tone-b.flac'].map(async name => [name, (await env.TEST_AUDIO.head(name))?.size]));
            return Response.json(Object.fromEntries(fixtures));
        }
        if ((path === '/api/test-accounts' || path === '/api/test-codes') && request.method === 'POST') {
            // Only the gateway can reach this Worker, so a request here already holds the site key.
            // The API still demands its bearer; the secret is added here so no person or log ever holds it.
            const minted = new Request(request);
            minted.headers.set('Authorization', `Bearer ${env.QA_AUTH_TOKEN}`);
            return ctx.exports.SiteApi.fetch(minted);
        }
        const backend = ['/healthz', '/api/library', '/api/test-codes', '/api/test-accounts', '/api/ingest'].includes(path) || /^\/(v1|rest)\//.test(path);
        return backend ? ctx.exports.SiteApi.fetch(request) : web.fetch(request, env, ctx);
    },
    // The fulfilment tick: only a deploy that armed storage schedules a cron, and the API runs it as it does in production.
    async scheduled(event, env, ctx) {
        await new Api(ctx, env).scheduled(event);
    },
};
