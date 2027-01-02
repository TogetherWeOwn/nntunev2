import { existsSync, mkdirSync, readFileSync, writeFileSync } from 'node:fs';
import { dirname } from 'node:path';
import { expect, test } from './playwright.ts';
import {
	evaluateCrossTabSwitch,
	evaluateJourney,
	validateJourneyMap,
	type CrossTabObservation,
	type JourneyMap,
	type JourneyObservation
} from './model.ts';
import { inspectLikedPage, runCrossTabSwitchCheck, runLibraryLikesJourney } from './journey.ts';
import { SESSION_BINDING_HEADER } from './synthetic-api-core.ts';

const map: JourneyMap = validateJourneyMap(
	JSON.parse(readFileSync(new URL('./journey-map.json', import.meta.url), 'utf8'))
);

interface EvidenceRecord {
	journey: string;
	lastVerifiedVersion: string;
	evidenceBoundary: JourneyMap['evidenceBoundary'];
	live?: { ok: boolean; observation: JourneyObservation };
	crossTab?: {
		ok: boolean;
		invalidatedOpenTab: boolean;
		memberBSeesLikeOnTracks: boolean;
		memberBSeesLikeOnLikedPage: boolean;
		memberBLikedRowCount: number;
		memberBLikedEmptyVisible: boolean;
		memberBControlHeartPressed: boolean;
		observation: CrossTabObservation;
	};
	negativeReplays: Array<{ fault: string; detectedCodes: string[] }>;
}

function recordEvidence(update: (current: EvidenceRecord) => void): void {
	const outPath = process.env['NNTUNE_VERIFY_EVIDENCE_OUT'];
	if (!outPath) return;
	const current: EvidenceRecord = existsSync(outPath)
		? (JSON.parse(readFileSync(outPath, 'utf8')) as EvidenceRecord)
		: {
			journey: map.journey,
			lastVerifiedVersion: map.lastVerifiedVersion,
			evidenceBoundary: map.evidenceBoundary,
			negativeReplays: []
		};
	update(current);
	mkdirSync(dirname(outPath), { recursive: true });
	writeFileSync(outPath, `${JSON.stringify(current, null, 2)}\n`, 'utf8');
}

test.use({ viewport: { width: 1440, height: 900 }, serviceWorkers: 'block' });

test('library likes persist for Member A across reload, stay hidden from Member B, and restore cleanly', async ({
	page,
	context,
	baseURL
}) => {
	const origin = new URL(baseURL!).origin;
	const observation = await runLibraryLikesJourney(page, context, origin, map, { kind: 'none' });
	const verdict = evaluateJourney(map, observation);
	recordEvidence((current) => {
		current.live = { ok: verdict.ok, observation };
	});
	expect(verdict.failures).toEqual([]);
	expect(verdict.ok).toBe(true);
});

test('switching to Member B in another tab immediately invalidates Member A’s Liked Songs view', async ({
	page,
	context,
	baseURL
}) => {
	const origin = new URL(baseURL!).origin;
	const observation = await runCrossTabSwitchCheck(page, context, origin, map);
	const verdict = evaluateCrossTabSwitch(map, observation);
	recordEvidence((current) => {
		current.crossTab = {
			ok: verdict.ok,
			invalidatedOpenTab: observation.invalidatedOpenTab,
			memberBSeesLikeOnTracks: observation.asB.tracksHeartPressed,
			memberBSeesLikeOnLikedPage: observation.asB.likedPageShowsTrack,
			memberBLikedRowCount: observation.asB.likedPageRowCount,
			memberBLikedEmptyVisible: observation.asB.likedPageEmptyVisible,
			memberBControlHeartPressed: observation.asB.controlHeartPressed,
			observation
		};
	});
	expect(verdict.failures).toEqual([]);
	expect(verdict.ok).toBe(true);
});

test('browser negative replay catches a lost like after reload on the real candidate UI', async ({
	page,
	context,
	baseURL
}) => {
	const origin = new URL(baseURL!).origin;
	const observation = await runLibraryLikesJourney(page, context, origin, map, {
		kind: 'drop-like-on-reload',
		accountId: map.accounts.a.id,
		trackId: map.tracks.primary.likeTargetId
	});
	const verdict = evaluateJourney(map, observation);
	const detectedCodes = verdict.failures.map((failure) => failure.code);
	recordEvidence((current) => {
		current.negativeReplays = [
			...current.negativeReplays.filter((item) => item.fault !== 'drop-like-on-reload'),
			{ fault: 'drop-like-on-reload', detectedCodes }
		];
	});
	expect(verdict.ok).toBe(false);
	expect(detectedCodes).toContain('lost-like-after-reload');
	expect(observation.afterLikeA.tracksHeartPressed).toBe(true);
	expect(observation.afterReloadA.tracksHeartPressed).toBe(false);
	expect(observation.afterReloadA.likedPageShowsTrack).toBe(false);
});

test('browser negative replay catches a like leaked to Member B on the real candidate UI', async ({
	page,
	context,
	baseURL
}) => {
	const origin = new URL(baseURL!).origin;
	const observation = await runLibraryLikesJourney(page, context, origin, map, {
		kind: 'leak-like-to-account',
		sourceAccountId: map.accounts.a.id,
		targetAccountId: map.accounts.b.id,
		trackId: map.tracks.primary.likeTargetId
	});
	const verdict = evaluateJourney(map, observation);
	const detectedCodes = verdict.failures.map((failure) => failure.code);
	recordEvidence((current) => {
		current.negativeReplays = [
			...current.negativeReplays.filter((item) => item.fault !== 'leak-like-to-account'),
			{ fault: 'leak-like-to-account', detectedCodes }
		];
	});
	expect(verdict.ok).toBe(false);
	expect(detectedCodes).toContain('wrong-account-like-shown');
	expect(observation.asB.tracksHeartPressed).toBe(true);
	expect(observation.asB.likedPageShowsTrack).toBe(true);
});

test('browser negative replay catches a control-only row on Member B’s Liked Songs page', async ({
	page,
	context,
	baseURL
}) => {
	const origin = new URL(baseURL!).origin;
	const observation = await runLibraryLikesJourney(page, context, origin, map, {
		kind: 'leak-control-track-to-account',
		targetAccountId: map.accounts.b.id,
		trackId: map.tracks.control.likeTargetId
	});
	const verdict = evaluateJourney(map, observation);
	const detectedCodes = verdict.failures.map((failure) => failure.code);
	recordEvidence((current) => {
		current.negativeReplays = [
			...current.negativeReplays.filter((item) => item.fault !== 'leak-control-track-to-account'),
			{ fault: 'leak-control-track-to-account', detectedCodes }
		];
	});
	expect(verdict.ok).toBe(false);
	expect(detectedCodes).toContain('wrong-account-like-shown');
	expect(observation.asB.likedPageShowsTrack).toBe(false);
	expect(observation.asB.likedPageRowCount).toBe(1);
	expect(observation.asB.likedPageEmptyVisible).toBe(false);
});

test('browser negative replay catches unrecognized API reads, unbound taste reads, pre-login probes, and unknown-target like writes', async ({
	page,
	context,
	baseURL
}) => {
	const origin = new URL(baseURL!).origin;
	const observation = await runLibraryLikesJourney(page, context, origin, map, {
		fault: { kind: 'none' },
		beforeSignInHook: async (activePage) => {
			await activePage.evaluate(async () => {
				await fetch('/v1/me/prelogin-probe', { credentials: 'include' });
			});
		},
		afterLikeHook: async (activePage) => {
			await activePage.evaluate(
				async ({ headerName, binding }) => {
					await fetch('/v1/me/taste/session', { credentials: 'include' });
					await fetch('/v1/me/unrecognized-probe', { credentials: 'include' });
					await fetch('/v1/me/likes/track/unknown-outside-fixture', {
						method: 'PUT',
						credentials: 'include',
						headers: { [headerName]: binding }
					});
				},
				{ headerName: SESSION_BINDING_HEADER, binding: map.accounts.a.sessionBinding }
			);
		}
	});
	const verdict = evaluateJourney(map, observation);
	const detectedCodes = verdict.failures.map((failure) => failure.code);
	recordEvidence((current) => {
		current.negativeReplays = [
			...current.negativeReplays.filter((item) => item.fault !== 'unexpected-api-and-write'),
			{ fault: 'unexpected-api-and-write', detectedCodes }
		];
	});
	expect(verdict.ok).toBe(false);
	expect(detectedCodes).toContain('unexpected-network');
	expect(detectedCodes).toContain('unexpected-write');
	expect(observation.unexpectedRequests).toContain('GET /v1/me/prelogin-probe');
	expect(observation.unexpectedRequests).toContain('GET /v1/me/taste/session [session_binding_mismatch]');
	expect(observation.unexpectedRequests).toContain('GET /v1/me/unrecognized-probe');
	expect(observation.unexpectedRequests).toContain('PUT /v1/me/likes/track/unknown-outside-fixture');
});

test('browser negative replay catches cross-tab Member B DELETE writes and Member A like loss', async ({
	page,
	context,
	browser,
	baseURL
}) => {
	const origin = new URL(baseURL!).origin;
	const writeObs = await runCrossTabSwitchCheck(page, context, origin, map, {
		onMemberBPage: async (memberBPage) => {
			const status = await memberBPage.evaluate(
				async ({ targetId, headerName, binding }) => {
					const response = await fetch(`/v1/me/likes/track/${targetId}`, {
						method: 'DELETE',
						credentials: 'include',
						headers: { [headerName]: binding }
					});
					return response.status;
				},
				{
					targetId: map.tracks.primary.likeTargetId,
					headerName: SESSION_BINDING_HEADER,
					binding: map.accounts.b.sessionBinding
				}
			);
			expect(status).toBe(200);
		}
	});
	const writeVerdict = evaluateCrossTabSwitch(map, writeObs);
	const writeCodes = writeVerdict.failures.map((failure) => failure.code);
	expect(writeVerdict.ok).toBe(false);
	expect(writeCodes).toEqual(['unexpected-write']);
	expect(writeObs.unexpectedRequests).toEqual([]);

	const lostContext = await browser.newContext({ viewport: { width: 1440, height: 900 }, serviceWorkers: 'block' });
	try {
		const lostPage = await lostContext.newPage();
		const lostObs = await runCrossTabSwitchCheck(lostPage, lostContext, origin, map, {
			fault: {
				kind: 'drop-like-on-other-sign-in',
				triggerAccountId: map.accounts.b.id,
				victimAccountId: map.accounts.a.id,
				trackId: map.tracks.primary.likeTargetId
			}
		});
		const lostVerdict = evaluateCrossTabSwitch(map, lostObs);
		const lostCodes = lostVerdict.failures.map((failure) => failure.code);
		recordEvidence((current) => {
			current.negativeReplays = [
				...current.negativeReplays.filter(
					(item) => item.fault !== 'cross-tab-member-b-delete' && item.fault !== 'cross-tab-drop-member-a-like'
				),
				{ fault: 'cross-tab-member-b-delete', detectedCodes: writeCodes },
				{ fault: 'cross-tab-drop-member-a-like', detectedCodes: lostCodes }
			];
		});
		expect(lostVerdict.ok).toBe(false);
		expect(lostCodes).toContain('lost-like-after-return');
		expect(lostObs.returnedA.tracksHeartPressed).toBe(false);
		expect(lostObs.returnedA.likedPageShowsTrack).toBe(false);
	} finally {
		await lostContext.close();
	}
});

test('only the exact visible title in the liked track row counts in either tab', async ({ page, context }) => {
	const { primary, control } = map.tracks;
	for (const tab of [page, await context.newPage()]) {
		for (const [id, title, expected] of [
			[primary.id, primary.title, true],
			[primary.id, `<span hidden>${primary.title}</span>`, false],
			[primary.id, `${primary.title} (Live)`, false],
			[control.id, primary.title, false],
			[primary.id, control.title, false]
		] as const) {
			await tab.setContent(`<main><ul aria-label="Liked Songs"><li data-id="${id}">
				<span class="title-cell"><span class="title">${title}</span></span>
				<span class="artist">${primary.title}</span>
			</li></ul></main>`);
			expect((await inspectLikedPage(tab, map)).likedPageShowsTrack, `${id} / ${title}`).toBe(expected);
		}
	}
});
