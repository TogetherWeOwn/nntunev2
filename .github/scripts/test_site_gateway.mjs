const plans = '/v1/admin/plan-streams';

export default {
    async fetch(request, env) {
        const supplied = request.headers.get('X-NNTune-Test-Site-Key') ?? '';
        const refused = () => new Response('Not found', { status: 404 });
        if (!/^[A-Za-z0-9_-]{43}$/.test(supplied)) return refused();
        const encoder = new TextEncoder();
        const matches = key => key?.length === 43 && crypto.subtle.timingSafeEqual(encoder.encode(supplied), encoder.encode(key));
        const proof = !!matches(env.TEST_PROOF_KEY);
        if (!proof && !matches(env.TEST_SITE_KEY)) return refused();

        // Only the automated checks edit Pro. They cannot write a tester's limit, even during cleanup.
        const path = new URL(request.url).pathname;
        const visible = id => (id === 'pro') === proof;
        if (request.method === 'PUT' && path.startsWith(plans + '/') && !visible(path.slice(plans.length + 1))) {
            return refused();
        }
        const clean = new Request(request);
        clean.headers.delete('X-NNTune-Test-Site-Key');
        const response = await env.APP.fetch(clean);
        if (request.method !== 'GET' || path !== plans || response.status !== 200) return response;
        const data = await response.json();
        data.plans = data.plans.filter(plan => visible(plan.plan_id));
        const headers = new Headers(response.headers);
        headers.delete('content-length');
        headers.delete('content-encoding');
        return Response.json(data, { headers });
    },
};
