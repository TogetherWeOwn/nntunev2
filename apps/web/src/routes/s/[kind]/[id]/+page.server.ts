import { loadShare } from '#lib/share-pages/load.js';
import type { PageServerLoad } from './$types';

export const load: PageServerLoad = loadShare;
