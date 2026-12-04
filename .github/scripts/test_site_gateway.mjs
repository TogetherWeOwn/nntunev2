export default {
    async fetch(request, env) {
        const supplied = request.headers.get('X-NNTune-Test-Site-Key') ?? '';
        const expected = env.TEST_SITE_KEY;
        if (!expected || !/^[A-Za-z0-9_-]{43}$/.test(supplied) ||
            !crypto.subtle.timingSafeEqual(new TextEncoder().encode(supplied), new TextEncoder().encode(expected))) {
            return new Response('Not found', { status: 404 });
        }
        const clean = new Request(request);
        clean.headers.delete('X-NNTune-Test-Site-Key');
        return env.APP.fetch(clean);
    },
};
