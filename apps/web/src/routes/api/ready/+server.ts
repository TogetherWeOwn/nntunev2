import { readyResponse } from '#lib/ready.js';

import type { RequestHandler } from './$types';

export const GET: RequestHandler = () => readyResponse();
