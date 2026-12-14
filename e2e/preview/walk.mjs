// Signed-in preview proof for the owner's album upload. A preview mints only members
// and its API is built without album publication, so this proves the page ships and
// that a member cannot complete an album. The upload itself needs the owner's Worker.
const CC0_RELEASE = '66ef0593-425d-44e2-9a3a-fc136ce572b5';

export default async function walk({ page, origin, shot, check }) {
  await page.goto(`${origin}/admin/albums`, { waitUntil: 'networkidle' });
  const heading = page.getByRole('heading', { level: 1, name: 'Upload an album' });
  await heading.waitFor();
  check('album-page-renders', await heading.isVisible());
  await shot('album-page');

  await page.getByLabel('Release MusicBrainz ID').fill(CC0_RELEASE);
  await page.getByRole('button', { name: 'Complete album' }).click();
  // Either refusal is right: the member's session lacks owner access.
  const refused = page.getByRole('alert').filter({ hasText: /Access was lost|unavailable/ });
  await refused.waitFor();
  const published = await page.getByText('Album published').count();
  check('member-cannot-complete-an-album', (await refused.isVisible()) && published === 0);
  await shot('album-member-refused');

  await page.setViewportSize({ width: 390, height: 844 });
  await shot('album-page-phone');
}
