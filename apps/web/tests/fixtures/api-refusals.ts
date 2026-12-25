import { readFileSync } from 'node:fs';

/** The refusals the API's own tests check, so browser specs answer with the same bodies. */
const contract = new URL('../../../../workers/api/tests/fixtures/api-web-contract.json', import.meta.url);
export const { refusals } = JSON.parse(readFileSync(contract, 'utf8')) as {
	refusals: Record<'private-listening' | 'lapsed', { status: number; body: object }>;
};
