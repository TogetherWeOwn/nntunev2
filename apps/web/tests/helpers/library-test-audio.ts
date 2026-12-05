import { readFileSync } from 'node:fs';
import type { Page } from '@playwright/test';
import { serveRangedAudio } from './private-music-fixture.js';

const audioPath = '/__test/library-audio/';
const wav = readFileSync(
	new URL('../../../../fixtures/synthetic-audio/player-seek/seek-fixture.wav', import.meta.url)
);

export function libraryAudioUrl(id: string): string {
	return `${audioPath}${encodeURIComponent(id)}.wav`;
}

export async function mockLibraryAudio(page: Page): Promise<void> {
	await page.route(`**${audioPath}*.wav`, (route) => serveRangedAudio(route, wav, 'audio/wav'));
}
