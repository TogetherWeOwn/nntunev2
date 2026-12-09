import { PUBLIC_API_BASE_URL } from '$app/env/public';
import { ApiClient } from '../api/client.js';
import type { AccountSession } from '../auth-fence.js';

export const accountApi = (owner: AccountSession) =>
	new ApiClient({ baseUrl: PUBLIC_API_BASE_URL, session: { owner } });
