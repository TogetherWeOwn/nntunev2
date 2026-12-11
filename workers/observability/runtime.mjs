const DELIVERY_MS = 5000;

export function webhookEndpoint(value) {
  // Validate raw spelling as well as parsed authority: URL normalizes default
  // ports, dot segments and some escapes that are not accepted configuration.
  if (typeof value !== 'string'
    || !/^https:\/\/discord\.com\/api\/webhooks\/[0-9]{1,32}\/[A-Za-z0-9_-]{1,256}$/.test(value)) return null;
  try {
    const url = new URL(value);
    if (url.protocol !== 'https:' || url.hostname !== 'discord.com'
      || url.username || url.password || url.port || url.search || url.hash) return null;
    return value;
  } catch {
    return null;
  }
}

export async function deliver(endpoint, payload) {
  const controller = new AbortController();
  let timer;
  const deadline = new Promise((resolve) => {
    timer = setTimeout(() => { controller.abort(); resolve(false); }, DELIVERY_MS);
  });
  const attempt = (async () => {
    try {
      const response = await fetch(endpoint, {
        method: 'POST', redirect: 'manual', headers: { 'content-type': 'application/json' },
        body: JSON.stringify(payload), signal: controller.signal,
      });
      if (response.body) await response.body.cancel();
      return response.ok;
    } catch {
      return false;
    }
  })();
  const accepted = await Promise.race([attempt, deadline]);
  clearTimeout(timer);
  return accepted;
}
