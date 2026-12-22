import { json } from '@sveltejs/kit';

import { APP_VERSION } from '#lib/version.js';

import type { RequestHandler } from './$types';

export const GET: RequestHandler = () =>
	json({ ok: true, version: APP_VERSION }, { headers: { 'cache-control': 'no-store' } });
