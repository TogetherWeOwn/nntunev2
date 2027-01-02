// Apart from preview-signed-in-shots.mjs, which runs the walk while it still loads: a walk that imports that file waits
// for it forever.

// The one album that plays, for the preview's listener only.
export const TEST_TONES_PATH = '/album/0bbeff2d-9260-5630-a62f-a0621ca47991';

// The synthetic accounts of site_playback.py. The preview mails nothing: it hands out the code of an example.test address.
export async function signIn(page, origin, account) {
  await page.goto(`${origin}/login`);
  const status = await page.evaluate(async (email) => {
    const post = (path, body) => fetch(path, {
      method: 'POST', headers: { 'content-type': 'application/json' }, body: JSON.stringify(body),
    });
    await post('/v1/auth/magic/start', { email });
    const { magic_token: token } = await (await post('/api/test-codes', { email })).json();
    return (await post('/v1/auth/magic/finish', { token })).status;
  }, `preview-${account}@example.test`);
  if (status !== 200) throw new Error(`sign-in as the preview ${account} failed (HTTP ${status})`);
}
