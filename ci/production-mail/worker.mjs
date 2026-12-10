const AUTH = /^[0-9a-f]{64}$/;
const TOKEN = /^[A-Za-z0-9_-]{43}$/;
const CONTACT = /^[^\s@,<>]+@[^\s@,<>]+\.[^\s@,<>]+$/;
const MAX_BODY_BYTES = 1024;
const encoder = new TextEncoder();
const sender = 'sign-in@notify.nntune.com';

function reply(status, headers = {}) {
  return new Response(null, { status, headers: { 'cache-control': 'no-store', ...headers } });
}

async function equalBearer(header, secret) {
  if (!header.startsWith('Bearer ') || !AUTH.test(header.slice(7)) || !AUTH.test(secret)) return false;
  const [presented, expected] = await Promise.all([header.slice(7), secret].map(async value =>
    new Uint8Array(await crypto.subtle.digest('SHA-256', encoder.encode(value)))));
  let difference = 0;
  for (let i = 0; i < expected.length; i += 1) difference |= presented[i] ^ expected[i];
  return difference === 0;
}

async function readPayload(request) {
  if (!request.body) return null;
  const reader = request.body.getReader();
  const decoder = new TextDecoder('utf-8', { fatal: true });
  let text = '';
  let bytes = 0;
  try {
    while (true) {
      const { done, value } = await reader.read();
      if (done) return JSON.parse(text + decoder.decode());
      bytes += value.byteLength;
      if (bytes > MAX_BODY_BYTES) {
        await reader.cancel();
        return null;
      }
      text += decoder.decode(value, { stream: true });
    }
  } catch {
    return null;
  } finally {
    reader.releaseLock();
  }
}

async function dispatch(request, env, route) {
  if (route === 'unknown') return reply(404);
  if (!(await equalBearer(request.headers.get('authorization') ?? '', env.MAIL_RELAY_BEARER))) {
    return reply(401);
  }
  if (route === '/healthz') {
    if (request.method !== 'GET') return reply(405);
    return reply(204, { 'x-build-sha': env.BUILD_SHA, 'x-mail-binding': env.EMAIL ? 'present' : 'absent' });
  }
  if (request.method !== 'POST') return reply(405);
  if (request.headers.get('content-type') !== 'application/json') return reply(415);

  const body = await readPayload(request);
  if (!body || Object.keys(body).length !== 3 || typeof body.to !== 'string' ||
    typeof body.token !== 'string' || !TOKEN.test(body.token) ||
    body.magic_link !== `https://nntune.com/auth/magic?token=${body.token}`) return reply(400);
  const recipient = body.to.trim().toLowerCase();
  if (!CONTACT.test(recipient) || recipient !== env.MAIL_RELAY_RECIPIENT) return reply(403);
  if (!env.EMAIL) return reply(503);

  try {
    const result = await env.EMAIL.send({
      from: sender,
      to: recipient,
      subject: 'Sign in to NNTune',
      text: `Sign in using this link:\n${body.magic_link}\n\nOr enter this code in NNTune:\n${body.token}\n`,
    });
    return reply(typeof result?.messageId === 'string' && result.messageId ? 204 : 502);
  } catch {
    return reply(502);
  }
}

export default {
  async fetch(request, env) {
    const started = Date.now();
    const traceId = crypto.randomUUID().replaceAll('-', '');
    const requestId = traceId.slice(0, 16);
    const url = new URL(request.url);
    const route = !url.search && ['/healthz', '/send'].includes(url.pathname) ? url.pathname : 'unknown';
    const response = await dispatch(request, env, route).catch(() => reply(500));
    response.headers.set('x-request-id', requestId);
    const { status, headers } = response;
    const end = Date.now();
    console.log({
      ts: new Date(end).toISOString(), level: status >= 500 ? 'error' : status >= 400 ? 'warn' : 'info',
      worker: 'mail-relay', trace_id: traceId, event: 'mail-relay.request.served',
      fields: {
        request_id: requestId, route, build_sha: env.BUILD_SHA,
        duration_ms: end - started, status_code: status,
        error_class: status >= 500 ? 'server_error' : status >= 400 ? 'client_error' : null,
      },
    });
    return status >= 400 && request.method !== 'HEAD'
      ? Response.json({ request_id: requestId }, { status, headers }) : response;
  },
};
