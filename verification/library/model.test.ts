import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import test from 'node:test';
import {
	evaluateJourney,
	REQUIRED_STEPS,
	validateJourneyMap,
	type JourneyMap,
	type JourneyObservation,
	type SurfaceObservation
} from './model.ts';
import {
	createSyntheticLibraryRouter,
	SESSION_BINDING_HEADER,
	SYNTHETIC_SESSION_COOKIE
} from './synthetic-api-core.ts';

function loadRawMap(): Record<string, unknown> {
	return JSON.parse(readFileSync(new URL('./journey-map.json', import.meta.url), 'utf8')) as Record<string, unknown>;
}

function loadMap(): JourneyMap {
	return validateJourneyMap(loadRawMap());
}

const EMPTY_SURFACE: SurfaceObservation = {
	tracksHeartPressed: false,
	likedPageShowsTrack: false,
	likedPageRowCount: 0,
	likedPageEmptyVisible: true,
	controlHeartPressed: false
};

const LIKED_SURFACE: SurfaceObservation = {
	tracksHeartPressed: true,
	likedPageShowsTrack: true,
	likedPageRowCount: 1,
	likedPageEmptyVisible: false,
	controlHeartPressed: false
};

function cleanObservation(map: JourneyMap): JourneyObservation {
	return {
		initialA: { ...EMPTY_SURFACE },
		afterLikeA: { tracksHeartPressed: true, controlHeartPressed: false },
		afterReloadA: { ...LIKED_SURFACE },
		asB: { ...EMPTY_SURFACE },
		returnedA: { ...LIKED_SURFACE },
		afterCleanupA: { ...EMPTY_SURFACE },
		writes: [
			{ accountId: map.accounts.a.id, method: 'PUT', targetId: map.tracks.primary.likeTargetId, bindingMatched: true },
			{ accountId: map.accounts.a.id, method: 'DELETE', targetId: map.tracks.primary.likeTargetId, bindingMatched: true }
		],
		unexpectedRequests: []
	};
}

test('journey-map.json passes schema validation and records accounts, track, steps, boundary, cleanup, and version', () => {
	const map = loadMap();
	assert.equal(map.accounts.a.id, 'member-a');
	assert.equal(map.accounts.b.id, 'member-b');
	assert.equal(map.tracks.primary.title, 'Coral Horizon');
	assert.equal(map.evidenceBoundary.claimScope, 'synthetic-ui-and-client-isolation');
	assert.ok(map.evidenceBoundary.liveBackendGaps.includes('https-host-session-cookie-contract'));
	assert.deepEqual(
		map.steps.map(({ id, actor }) => ({ id, actor })),
		[...REQUIRED_STEPS]
	);
	assert.ok(map.reusedAssets.includes('apps/web/tests/library-account-likes.spec.ts'));
	assert.ok(map.reusedAssets.includes('apps/web/tests/account-switch-library-playback.spec.ts'));
});

test('validateJourneyMap rejects bad session bindings, duplicate accounts, and missing evidenceBoundary', () => {
	const badBinding = loadRawMap() as { accounts: { a: { sessionBinding: string } } };
	badBinding.accounts.a.sessionBinding = 'short';
	assert.throws(() => validateJourneyMap(badBinding), /sessionBinding/);

	const duplicateBinding = loadRawMap() as { accounts: { a: { sessionBinding: string }; b: { sessionBinding: string } } };
	duplicateBinding.accounts.b.sessionBinding = duplicateBinding.accounts.a.sessionBinding;
	assert.throws(() => validateJourneyMap(duplicateBinding), /distinct/);

	const missingBoundary = loadRawMap();
	delete missingBoundary['evidenceBoundary'];
	assert.throws(() => validateJourneyMap(missingBoundary), /evidenceBoundary/);

	const emptyGaps = loadRawMap() as { evidenceBoundary: { liveBackendGaps: string[] } };
	emptyGaps.evidenceBoundary.liveBackendGaps = [];
	assert.throws(() => validateJourneyMap(emptyGaps), /liveBackendGaps/);
});

test('validateJourneyMap rejects duplicated, reordered, extra, or misassigned steps', () => {
	const duplicated = loadRawMap() as { steps: Array<Record<string, unknown>> };
	duplicated.steps.push(structuredClone(duplicated.steps[0]!));
	assert.throws(() => validateJourneyMap(duplicated), /exactly once/);

	const reordered = loadRawMap() as { steps: Array<Record<string, unknown>> };
	[reordered.steps[3], reordered.steps[4]] = [reordered.steps[4]!, reordered.steps[3]!];
	assert.throws(() => validateJourneyMap(reordered), /must be reload-as-a/);

	const wrongActor = loadRawMap() as { steps: Array<Record<string, unknown>> };
	wrongActor.steps[4]!['actor'] = 'member-a';
	assert.throws(() => validateJourneyMap(wrongActor), /actor for switch-to-b must be member-b/);
});

test('evaluateJourney passes for a clean account-scoped like journey', () => {
	const map = loadMap();
	const result = evaluateJourney(map, cleanObservation(map));
	assert.equal(result.ok, true);
	assert.deepEqual(result.failures, []);
});

test('negative replay detects a lost like after reload on either /library/tracks or /library/liked', () => {
	const map = loadMap();
	for (const lost of [
		{ ...EMPTY_SURFACE },
		{ tracksHeartPressed: false, likedPageShowsTrack: true, likedPageRowCount: 1, likedPageEmptyVisible: false, controlHeartPressed: false },
		{ tracksHeartPressed: true, likedPageShowsTrack: false, likedPageRowCount: 0, likedPageEmptyVisible: true, controlHeartPressed: false }
	]) {
		const result = evaluateJourney(map, {
			...cleanObservation(map),
			afterReloadA: lost
		});
		assert.equal(result.ok, false);
		assert.ok(result.failures.some((failure) => failure.code === 'lost-like-after-reload'));
	}
});

test('negative replay detects a like shown to the wrong account on either /library/tracks or /library/liked', () => {
	const map = loadMap();
	for (const leaked of [
		{ ...LIKED_SURFACE },
		{ tracksHeartPressed: true, likedPageShowsTrack: false, likedPageRowCount: 0, likedPageEmptyVisible: true, controlHeartPressed: false },
		{ tracksHeartPressed: false, likedPageShowsTrack: true, likedPageRowCount: 1, likedPageEmptyVisible: false, controlHeartPressed: false }
	]) {
		const result = evaluateJourney(map, {
			...cleanObservation(map),
			asB: leaked
		});
		assert.equal(result.ok, false);
		assert.ok(result.failures.some((failure) => failure.code === 'wrong-account-like-shown'));
	}
});

test('negative replay rejects a control-only row or missing empty state on initialA, asB, afterCleanupA, and extra rows on liked states', () => {
	const map = loadMap();
	const controlOnlyRow: SurfaceObservation = {
		tracksHeartPressed: false,
		likedPageShowsTrack: false,
		likedPageRowCount: 1,
		likedPageEmptyVisible: false,
		controlHeartPressed: false
	};
	const missingEmptyMessage: SurfaceObservation = {
		tracksHeartPressed: false,
		likedPageShowsTrack: false,
		likedPageRowCount: 0,
		likedPageEmptyVisible: false,
		controlHeartPressed: false
	};

	for (const badEmpty of [controlOnlyRow, missingEmptyMessage]) {
		const badInitial = evaluateJourney(map, { ...cleanObservation(map), initialA: badEmpty });
		assert.equal(badInitial.ok, false);
		assert.ok(badInitial.failures.some((failure) => failure.code === 'initial-state-dirty'));

		const badB = evaluateJourney(map, { ...cleanObservation(map), asB: badEmpty });
		assert.equal(badB.ok, false);
		assert.ok(badB.failures.some((failure) => failure.code === 'wrong-account-like-shown'));

		const badCleanup = evaluateJourney(map, { ...cleanObservation(map), afterCleanupA: badEmpty });
		assert.equal(badCleanup.ok, false);
		assert.ok(badCleanup.failures.some((failure) => failure.code === 'cleanup-not-restored'));
	}

	const extraRowWhenLiked: SurfaceObservation = { ...LIKED_SURFACE, likedPageRowCount: 2 };
	for (const phase of ['afterReloadA', 'returnedA'] as const) {
		const extra = evaluateJourney(map, { ...cleanObservation(map), [phase]: extraRowWhenLiked });
		assert.equal(extra.ok, false);
		assert.ok(extra.failures.some((failure) => failure.code === 'unexpected-liked-rows'));
	}
});

test('negative replay detects lost like after returning to A, failed cleanup, control mutation, and wrong-account writes', () => {
	const map = loadMap();

	const lostReturn = evaluateJourney(map, {
		...cleanObservation(map),
		returnedA: { ...EMPTY_SURFACE }
	});
	assert.equal(lostReturn.ok, false);
	assert.ok(lostReturn.failures.some((failure) => failure.code === 'lost-like-after-return'));

	const dirtyCleanup = evaluateJourney(map, {
		...cleanObservation(map),
		afterCleanupA: { ...LIKED_SURFACE }
	});
	assert.equal(dirtyCleanup.ok, false);
	assert.ok(dirtyCleanup.failures.some((failure) => failure.code === 'cleanup-not-restored'));

	const controlMutated = evaluateJourney(map, {
		...cleanObservation(map),
		afterReloadA: { ...LIKED_SURFACE, controlHeartPressed: true }
	});
	assert.equal(controlMutated.ok, false);
	assert.ok(controlMutated.failures.some((failure) => failure.code === 'control-track-mutated'));

	const wrongWriter = evaluateJourney(map, {
		...cleanObservation(map),
		writes: [
			{ accountId: map.accounts.b.id, method: 'PUT', targetId: map.tracks.primary.likeTargetId, bindingMatched: true },
			{ accountId: map.accounts.a.id, method: 'DELETE', targetId: map.tracks.primary.likeTargetId, bindingMatched: true }
		]
	});
	assert.equal(wrongWriter.ok, false);
	assert.ok(wrongWriter.failures.some((failure) => failure.code === 'unexpected-write'));
});

test('synthetic API router records unrecognized GET calls, unknown-target like writes, and control-track leak fault', () => {
	const map = loadMap();
	const origin = 'http://localhost:4173';
	const router = createSyntheticLibraryRouter(origin, map, { kind: 'none' });
	const cookieA = `${SYNTHETIC_SESSION_COOKIE}=${map.accounts.a.id}`;

	const login = router.handle({
		url: `${origin}/v1/auth/magic/finish`,
		method: 'POST',
		resourceType: 'fetch',
		cookieHeader: null,
		bindingHeader: null,
		jsonBody: { token: map.accounts.a.magicToken }
	});
	assert.equal(login.action, 'fulfill');
	assert.equal(login.status, 200);
	assert.match(login.headers?.['set-cookie'] ?? '', new RegExp(`^${SYNTHETIC_SESSION_COOKIE}=member-a;.*HttpOnly`));

	const allowedRead = router.handle({
		url: `${origin}/v1/me/taste-exclusions`,
		method: 'GET',
		resourceType: 'fetch',
		cookieHeader: cookieA,
		bindingHeader: null,
		jsonBody: null
	});
	assert.equal(allowedRead.action, 'fulfill');
	assert.equal(allowedRead.status, 200);
	assert.deepEqual(router.unexpectedRequests, []);

	const unknownGet = router.handle({
		url: `${origin}/v1/me/unknown-probe`,
		method: 'GET',
		resourceType: 'fetch',
		cookieHeader: cookieA,
		bindingHeader: null,
		jsonBody: null
	});
	assert.equal(unknownGet.action, 'fulfill');
	assert.equal(unknownGet.status, 404);
	assert.deepEqual(router.unexpectedRequests, ['GET /v1/me/unknown-probe']);

	const unknownWrite = router.handle({
		url: `${origin}/v1/me/likes/track/outside-fixture`,
		method: 'PUT',
		resourceType: 'fetch',
		cookieHeader: cookieA,
		bindingHeader: map.accounts.a.sessionBinding,
		jsonBody: null
	});
	assert.equal(unknownWrite.action, 'fulfill');
	assert.equal(unknownWrite.status, 404);
	assert.deepEqual(router.unexpectedRequests, [
		'GET /v1/me/unknown-probe',
		'PUT /v1/me/likes/track/outside-fixture'
	]);
	assert.deepEqual(router.writes, [
		{ accountId: 'member-a', method: 'PUT', targetId: 'outside-fixture', bindingMatched: true }
	]);

	const controlLeakRouter = createSyntheticLibraryRouter(origin, map, {
		kind: 'leak-control-track-to-account',
		targetAccountId: map.accounts.b.id,
		trackId: map.tracks.control.likeTargetId
	});
	const leakedLikes = controlLeakRouter.handle({
		url: `${origin}/v1/me/likes`,
		method: 'GET',
		resourceType: 'fetch',
		cookieHeader: `${SYNTHETIC_SESSION_COOKIE}=${map.accounts.b.id}`,
		bindingHeader: null,
		jsonBody: null
	});
	assert.equal(leakedLikes.action, 'fulfill');
	assert.equal(leakedLikes.status, 200);
	const leakedItems = (leakedLikes.json as { items: Array<{ target_id: string }> }).items;
	assert.deepEqual(
		leakedItems.map((item) => item.target_id),
		[map.tracks.control.likeTargetId]
	);

	const verdict = evaluateJourney(map, {
		...cleanObservation(map),
		writes: [...cleanObservation(map).writes, ...router.writes],
		unexpectedRequests: [...router.unexpectedRequests]
	});
	assert.equal(verdict.ok, false);
	const codes = verdict.failures.map((failure) => failure.code);
	assert.ok(codes.includes('unexpected-write'));
	assert.ok(codes.includes('unexpected-network'));
	assert.equal(SESSION_BINDING_HEADER, 'x-nntune-session-binding');
});
