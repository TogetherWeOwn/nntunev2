import { isDeepStrictEqual } from 'node:util';
import { quiet } from './album-versions.ts';

export default async function walk({ page, origin, shot, check }) {
  const quartet = '/artist/e0bd49e1-760f-58d3-920b-73e458d6fc58';
  const duo = '/artist/e565a316-6b55-5ae2-be3e-c92638159115';
  const deluxe = 'First Light (Deluxe Edition)';
  const releases = page.getByRole('region', { name: 'Releases', exact: true });
  const cards = releases.getByRole('link');
  const tracks = title => page.getByRole('list', { name: `${title} tracks`, exact: true }).getByRole('listitem');
  // The preview's few database sessions can refuse a read. Press what a listener would, but only
  // twice in the whole walk: a page that keeps needing it is broken.
  let presses = 0;
  const shown = async (wanted, name) => {
    const retry = page.getByRole('main').getByRole('button', { name: 'Try again', exact: true });
    for (;;) {
      await wanted.or(retry).first().waitFor();
      if (await wanted.isVisible()) return;
      if (presses === 2) throw new Error(`${name} did not load, and this walk has already tried twice`);
      presses++;
      console.log(`${name} did not load, pressing Try again`);
      await retry.first().click();
    }
  };
  const choose = async (menu, name) => {
    const button = page.getByRole('button', { name: menu });
    await button.click();
    await page.getByRole('menuitemcheckbox', { name, exact: true }).click();
    // The menu closes before the account check finishes and applies the selection.
    await button.and(page.getByRole('button', { name })).waitFor();
  };
  const grid = async (name, titles) => {
    await shown(cards.first(), name);
    check(name, isDeepStrictEqual(await cards.allTextContents(), titles));
    await shot(name);
  };
  const list = async (name, titles, counts) => {
    // The desktop pane can show the last song while More releases is still below it.
    const more = releases.getByRole('button', { name: 'More releases' });
    for (const title of titles) {
      const heading = releases.getByRole('heading', { name: title, exact: true });
      await heading.or(more).first().evaluate(node => node.scrollIntoView({ block: 'center' }));
      await shown(tracks(title).first(), title);
    }
    const headings = await releases.getByRole('heading', { level: 2 }).allTextContents();
    const songs = await Promise.all(titles.map(title => tracks(title).count()));
    check(name, isDeepStrictEqual(headings, titles) && isDeepStrictEqual(songs, counts));
    await page.getByRole('heading', { level: 1 }).scrollIntoViewIfNeeded();
    await shot(name);
  };

  const newest = ['Harbour Lights', 'Low Tide', 'Second Tide', deluxe, 'First Light'];
  await page.goto(origin + quartet);
  const all = page.getByRole('link', { name: 'Show all Discography' });
  await shown(all, 'artist');
  await quiet(page);
  await all.click();
  await shown(releases, 'artist discography');
  check('artist-to-discography', new URL(page.url()).pathname === quartet + '/discography');
  await list('quartet-list', newest, [3, 2, 4, 4, 3]);

  await choose('Sort and view', 'Grid');
  await grid('quartet-newest-first', newest);
  await choose('Release type', 'Singles and EPs');
  await grid('quartet-singles-and-eps', ['Harbour Lights', 'Low Tide']);
  await choose('Release type', 'Albums');
  await choose('Sort and view', 'Title');
  await grid('quartet-albums-by-title', ['First Light', deluxe, 'Second Tide']);

  await releases.getByRole('link', { name: deluxe, exact: true }).click();
  await shown(tracks(deluxe).first(), deluxe);
  check('deluxe-has-bonus-track', await tracks(deluxe).count() === 4
    && await tracks(deluxe).getByText('Dawn Demo', { exact: true }).isVisible());
  await shot('first-light-deluxe');

  await page.setViewportSize({ width: 390, height: 844 });
  await quiet(page);
  await page.goto(origin + duo + '/discography');
  const duoTitles = ['Small Hours', 'Paper Boats'];
  await grid('duo-remembers-grid', duoTitles);
  await choose('Sort and view', 'List');
  await list('duo-list', duoTitles, [2, 3]);
}
