export default {
  async fetch(request, env) {
    if (!env.PROBE_KEY || request.headers.get('authorization') !== `Bearer ${env.PROBE_KEY}`) {
      return new Response(null, { status: 404 });
    }
    const path = new URL(request.url).pathname;
    if (path === '/burst') return new Response(null, { status: 503 });
    if (path === '/receipt') {
      return Response.json(await env.BURSTS.getByName('ts-nntunev2-cx5xx').syntheticDelivery());
    }
    return new Response(null, { status: 204 });
  },
};
