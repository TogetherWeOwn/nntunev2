import { expect, test } from 'vitest';

import { EngineClient } from './engineClient.js';

const ENGINE_PROTOCOL = 3;

function open(protocol: number) {
	const sent: string[] = [];
	const link = {
		call: async ({ type }: { type: string }) => {
			sent.push(type);
			return { code: 1 };
		}
	};
	const engine = Object.assign(Object.create(EngineClient.prototype), { protocol: ENGINE_PROTOCOL, sessions: 0, link }) as EngineClient;
	const play = engine.open({
		trackId: 'track',
		playId: 'play',
		serverPub: `04${'00'.repeat(64)}`,
		durationMs: 1000,
		fetchPiece: () => new Promise(() => {}),
		protocol
	});
	return { play, sent };
}

test('a start reply in another protocol is refused as unsupported before the engine opens it', async () => {
	const other = open(ENGINE_PROTOCOL + 1);
	await expect(other.play).rejects.toMatchObject({ code: 'unsupported' });
	expect(other.sent).toEqual([]);

	const same = open(ENGINE_PROTOCOL);
	await expect(same.play).rejects.toMatchObject({ code: 'auth' });
	expect(same.sent).toEqual(['open']);
});
