import type { Page } from '@playwright/test';

/** Play, Shuffle and radio start nothing until the hidden list has answered, so a spec that presses them needs one. */
export const hideNoSongs = (page: Page) => page.route('**/v1/me/hidden', (route) => route.fulfill({ json: { tracks: [], artists: [] } }));
