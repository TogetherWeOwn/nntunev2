import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import test from 'node:test';
import { evaluateJourney, validateJourneyMap, type JourneyMap, type JourneyObservation } from './model.ts';

function loadMap(): JourneyMap {
	const raw: unknown = JSON.parse(readFileSync(new URL('./journey-map.json', import.meta.url), 'utf8'));
	return validateJourneyMap(raw);
}

function cleanObservation(map: JourneyMap): JourneyObservation {
	return {
		initialA: { tracksHeartPressed: false, likedPageShowsTrack: false, controlHeartPressed: false },
		afterLikeA: { tracksHeartPressed: true, controlHeartPressed: false },
		afterReloadA: { tracksHeartPressed: true, likedPageShowsTrack: true, controlHeartPressed: false },
		asB: { tracksHeartPressed: false, likedPageShowsTrack: false, controlHeartPressed: false },
		returnedA: { tracksHeartPressed: true, likedPageShowsTrack: true, controlHeartPressed: false },
		afterCleanupA: { tracksHeartPressed: false, likedPageShowsTrack: false, controlHeartPressed: false },
		writes: [
			{ accountId: map.accounts.a.id, method: 'PUT', targetId: map.tracks.primary.likeTargetId, bindingMatched: true },
			{ accountId: map.accounts.a.id, method: 'DELETE', targetId: map.tracks.primary.likeTargetId, bindingMatched: true }
		],
		unexpectedRequests: []
	};
}

test('journey-map.json passes schema validation and records accounts, track, steps, cleanup, and version', () => {
	const map = loadMap();
	assert.equal(map.accounts.a.id, 'member-a');
	assert.equal(map.accounts.b.id, 'member-b');
	assert.equal(map.tracks.primary.title, 'Coral Horizon');
	assert.ok(map.reusedAssets.includes('apps/web/tests/library-account-likes.spec.ts'));
	assert.ok(map.reusedAssets.includes('apps/web/tests/account-switch-library-playback.spec.ts'));
});

test('validateJourneyMap rejects bad session bindings and duplicate synthetic accounts', () => {
	const raw = JSON.parse(readFileSync(new URL('./journey-map.json', import.meta.url), 'utf8')) as Record<string, unknown>;
	const badBinding = structuredClone(raw) as { accounts: { a: { sessionBinding: string } } };
	badBinding.accounts.a.sessionBinding = 'short';
	assert.throws(() => validateJourneyMap(badBinding), /sessionBinding/);

	const duplicateBinding = structuredClone(raw) as { accounts: { a: { sessionBinding: string }; b: { sessionBinding: string } } };
	duplicateBinding.accounts.b.sessionBinding = duplicateBinding.accounts.a.sessionBinding;
	assert.throws(() => validateJourneyMap(duplicateBinding), /distinct/);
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
		{ tracksHeartPressed: false, likedPageShowsTrack: false },
		{ tracksHeartPressed: false, likedPageShowsTrack: true },
		{ tracksHeartPressed: true, likedPageShowsTrack: false }
	]) {
		const result = evaluateJourney(map, {
			...cleanObservation(map),
			afterReloadA: { ...lost, controlHeartPressed: false }
		});
		assert.equal(result.ok, false);
		assert.ok(result.failures.some((failure) => failure.code === 'lost-like-after-reload'));
	}
});

test('negative replay detects a like shown to the wrong account on either /library/tracks or /library/liked', () => {
	const map = loadMap();
	for (const leaked of [
		{ tracksHeartPressed: true, likedPageShowsTrack: true },
		{ tracksHeartPressed: true, likedPageShowsTrack: false },
		{ tracksHeartPressed: false, likedPageShowsTrack: true }
	]) {
		const result = evaluateJourney(map, {
			...cleanObservation(map),
			asB: { ...leaked, controlHeartPressed: false }
		});
		assert.equal(result.ok, false);
		assert.ok(result.failures.some((failure) => failure.code === 'wrong-account-like-shown'));
	}
});

test('negative replay detects lost like after returning to A, failed cleanup, control mutation, and wrong-account writes', () => {
	const map = loadMap();

	const lostReturn = evaluateJourney(map, {
		...cleanObservation(map),
		returnedA: { tracksHeartPressed: false, likedPageShowsTrack: false, controlHeartPressed: false }
	});
	assert.equal(lostReturn.ok, false);
	assert.ok(lostReturn.failures.some((failure) => failure.code === 'lost-like-after-return'));

	const dirtyCleanup = evaluateJourney(map, {
		...cleanObservation(map),
		afterCleanupA: { tracksHeartPressed: true, likedPageShowsTrack: true, controlHeartPressed: false }
	});
	assert.equal(dirtyCleanup.ok, false);
	assert.ok(dirtyCleanup.failures.some((failure) => failure.code === 'cleanup-not-restored'));

	const controlMutated = evaluateJourney(map, {
		...cleanObservation(map),
		afterReloadA: { tracksHeartPressed: true, likedPageShowsTrack: true, controlHeartPressed: true }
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
