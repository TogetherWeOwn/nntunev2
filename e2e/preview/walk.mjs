// Signed-in proof for #3177: unfiltered search and suggest on a preview. A preview has no private playback, so
// playable=1 filters nothing here; the real-PostgreSQL test covers the filter.
export default async function walk({ page, origin, shot, check }) {
  let api;
  page.on('response', (response) => {
    const url = new URL(response.url());
    if (url.pathname === '/v1/search') api ??= url.origin;
  });
  const show = async (query, name, wanted) => {
    await page.goto(`${origin}/search?q=${encodeURIComponent(query)}`, { waitUntil: 'domcontentloaded' });
    const seen = await page.getByText(wanted).first().waitFor({ timeout: 20_000 }).then(() => true, () => false);
    await shot(name);
    check(`${name}-lists-${wanted.toLowerCase().replace(/[^a-z0-9]+/g, '-')}`, seen);
  };
  await show('preview quartet', 'search-artist', 'Preview Quartet');
  await show('first light', 'search-album', 'First Light');
  check('search-called-the-api', Boolean(api));
  if (!api) return;
  const suggest = (query, extra = '') => page.evaluate(async ({ api, query, extra }) => {
    const response = await fetch(`${api}/v1/search/suggest?q=${encodeURIComponent(query)}${extra}`, { credentials: 'include' });
    return { status: response.status, body: await response.json().catch(() => null) };
  }, { api, query, extra });
  const plain = await suggest('preview');
  const names = (result) => (result.body?.items ?? []).map((item) => `${item.kind}:${item.title}`);
  check('suggest-answers', plain.status === 200);
  check('suggest-lists-the-artist', names(plain).includes('artist:Preview Quartet'));
  const flagged = await suggest('preview', '&playable=1');
  check('suggest-playable-matches-unfiltered-without-private-playback', flagged.status === 200 && names(flagged).join() === names(plain).join());
}
