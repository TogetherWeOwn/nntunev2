import { json } from '@sveltejs/kit';

import { BUILD_SHA } from '#lib/build.js';

import type { RequestHandler } from './$types';

export const GET: RequestHandler = () => {
	return json({ sha: BUILD_SHA }, { headers: { 'cache-control': 'no-store' } });
};
