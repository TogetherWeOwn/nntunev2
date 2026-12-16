// Signed-in preview proof for the owner's album upload on the track requests page.
// A preview mints only members and its API is built without album publication, so
// this proves a member is refused and never sees the upload form.
export default async function albumUploadMember({ page, origin, shot, check }) {
  await page.goto(`${origin}/admin/track-requests`, { waitUntil: 'networkidle' });
  const heading = page.getByRole('heading', { level: 1, name: 'Track requests' });
  await heading.waitFor();
  check('track-requests-page-renders', await heading.isVisible());
  await page.getByRole('alert').first().waitFor();
  const upload = await page.getByRole('heading', { name: 'Upload an album' }).count();
  check('member-sees-no-album-upload', upload === 0);
  await shot('track-requests-member');

  await page.setViewportSize({ width: 390, height: 844 });
  await shot('track-requests-member-phone');
}
