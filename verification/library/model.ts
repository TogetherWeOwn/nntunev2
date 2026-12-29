export type AccountId = 'member-a' | 'member-b';

export interface SyntheticAccount {
	readonly id: AccountId;
	readonly label: string;
	readonly email: string;
	readonly magicToken: string;
	readonly sessionBinding: string;
}

export interface SyntheticTrack {
	readonly id: string;
	readonly likeTargetId: string;
	readonly title: string;
	readonly artist: string;
	readonly durationMs: number;
}

export interface JourneyStep {
	readonly id: string;
	readonly actor: AccountId;
	readonly routes: readonly string[];
	readonly action: string;
	readonly visibleOutcome: string;
}

export interface EvidenceBoundary {
	readonly claimScope: 'synthetic-ui-and-client-isolation';
	readonly sessionCookie: string;
	readonly liveBackendGaps: readonly string[];
}

export interface JourneyMap {
	readonly schemaVersion: 1;
	readonly journey: 'nntune-library-likes';
	readonly goal: string;
	readonly lastVerifiedVersion: string;
	readonly evidenceBoundary: EvidenceBoundary;
	readonly accounts: {
		readonly a: SyntheticAccount;
		readonly b: SyntheticAccount;
	};
	readonly tracks: {
		readonly primary: SyntheticTrack;
		readonly control: SyntheticTrack;
	};
	readonly reusedAssets: readonly string[];
	readonly setup: readonly string[];
	readonly steps: readonly JourneyStep[];
	readonly cleanup: {
		readonly actor: AccountId;
		readonly action: string;
		readonly visibleOutcome: string;
	};
	readonly uncoveredFeatures: readonly string[];
	readonly undo: string;
}

export interface SurfaceObservation {
	readonly tracksHeartPressed: boolean;
	readonly likedPageShowsTrack: boolean;
	readonly likedPageRowCount: number;
	readonly likedPageEmptyVisible: boolean;
	readonly controlHeartPressed: boolean;
}

export interface WriteEvent {
	readonly accountId: AccountId;
	readonly method: 'PUT' | 'DELETE';
	readonly targetId: string;
	readonly bindingMatched: boolean;
}

export interface JourneyObservation {
	readonly initialA: SurfaceObservation;
	readonly afterLikeA: Pick<SurfaceObservation, 'tracksHeartPressed' | 'controlHeartPressed'>;
	readonly afterReloadA: SurfaceObservation;
	readonly asB: SurfaceObservation;
	readonly returnedA: SurfaceObservation;
	readonly afterCleanupA: SurfaceObservation;
	readonly writes: readonly WriteEvent[];
	readonly unexpectedRequests: readonly string[];
}

export interface CrossTabObservation {
	readonly invalidatedOpenTab: boolean;
	readonly asB: SurfaceObservation;
	readonly returnedA: SurfaceObservation;
	readonly afterCleanupA: SurfaceObservation;
	readonly writes: readonly WriteEvent[];
	readonly unexpectedRequests: readonly string[];
}

export type FaultMode =
	| { readonly kind: 'none' }
	| { readonly kind: 'drop-like-on-reload'; readonly accountId: AccountId; readonly trackId: string }
	| {
		readonly kind: 'drop-like-on-other-sign-in';
		readonly triggerAccountId: AccountId;
		readonly victimAccountId: AccountId;
		readonly trackId: string;
	}
	| {
		readonly kind: 'leak-like-to-account';
		readonly sourceAccountId: AccountId;
		readonly targetAccountId: AccountId;
		readonly trackId: string;
	}
	| {
		readonly kind: 'leak-control-track-to-account';
		readonly targetAccountId: AccountId;
		readonly trackId: string;
	};

export type VerificationFailureCode =
	| 'initial-state-dirty'
	| 'like-not-applied'
	| 'lost-like-after-reload'
	| 'wrong-account-like-shown'
	| 'lost-like-after-return'
	| 'cleanup-not-restored'
	| 'unexpected-liked-rows'
	| 'control-track-mutated'
	| 'unexpected-write'
	| 'unexpected-network';

export interface VerificationFailure {
	readonly code: VerificationFailureCode;
	readonly message: string;
}

export type VerificationResult =
	| { readonly ok: true; readonly failures: readonly [] }
	| { readonly ok: false; readonly failures: readonly VerificationFailure[] };

const VALID_BINDING = /^[\w-]{42}[AEIMQUYcgkosw048]$/;
const VALID_COMMIT = /^[0-9a-f]{40}$/;
const SYNTHETIC_EMAIL = /^[^@\s]+@example\.test$/;

export const REQUIRED_STEPS: readonly { readonly id: string; readonly actor: AccountId }[] = [
	{ id: 'sign-in-a', actor: 'member-a' },
	{ id: 'check-initial-a', actor: 'member-a' },
	{ id: 'like-as-a', actor: 'member-a' },
	{ id: 'reload-as-a', actor: 'member-a' },
	{ id: 'switch-to-b', actor: 'member-b' },
	{ id: 'return-to-a', actor: 'member-a' },
	{ id: 'restore-initial-state', actor: 'member-a' }
];

function asRecord(value: unknown, label: string): Record<string, unknown> {
	if (!value || typeof value !== 'object' || Array.isArray(value)) {
		throw new Error(`${label} must be an object`);
	}
	return value as Record<string, unknown>;
}

function nonEmptyString(value: unknown, label: string): string {
	if (typeof value !== 'string' || value.trim().length === 0) {
		throw new Error(`${label} must be a non-empty string`);
	}
	return value;
}

function stringList(value: unknown, label: string): string[] {
	if (!Array.isArray(value) || value.length === 0) {
		throw new Error(`${label} must be a non-empty string array`);
	}
	return value.map((entry, index) => nonEmptyString(entry, `${label}[${index}]`));
}

function parseAccount(raw: unknown, expectedId: AccountId, label: string): SyntheticAccount {
	const record = asRecord(raw, label);
	const id = nonEmptyString(record['id'], `${label}.id`);
	if (id !== expectedId) throw new Error(`${label}.id must be ${expectedId}`);
	const email = nonEmptyString(record['email'], `${label}.email`);
	if (!SYNTHETIC_EMAIL.test(email)) throw new Error(`${label}.email must use @example.test`);
	const sessionBinding = nonEmptyString(record['sessionBinding'], `${label}.sessionBinding`);
	if (!VALID_BINDING.test(sessionBinding)) {
		throw new Error(`${label}.sessionBinding must be a valid 43-char session binding`);
	}
	return {
		id: expectedId,
		label: nonEmptyString(record['label'], `${label}.label`),
		email,
		magicToken: nonEmptyString(record['magicToken'], `${label}.magicToken`),
		sessionBinding
	};
}

function parseTrack(raw: unknown, label: string): SyntheticTrack {
	const record = asRecord(raw, label);
	const durationMs = record['durationMs'];
	if (typeof durationMs !== 'number' || !Number.isSafeInteger(durationMs) || durationMs <= 0) {
		throw new Error(`${label}.durationMs must be a positive integer`);
	}
	return {
		id: nonEmptyString(record['id'], `${label}.id`),
		likeTargetId: nonEmptyString(record['likeTargetId'], `${label}.likeTargetId`),
		title: nonEmptyString(record['title'], `${label}.title`),
		artist: nonEmptyString(record['artist'], `${label}.artist`),
		durationMs
	};
}

function parseEvidenceBoundary(raw: unknown): EvidenceBoundary {
	const record = asRecord(raw, 'journeyMap.evidenceBoundary');
	const claimScope = nonEmptyString(record['claimScope'], 'journeyMap.evidenceBoundary.claimScope');
	if (claimScope !== 'synthetic-ui-and-client-isolation') {
		throw new Error('journeyMap.evidenceBoundary.claimScope must be synthetic-ui-and-client-isolation');
	}
	return {
		claimScope,
		sessionCookie: nonEmptyString(record['sessionCookie'], 'journeyMap.evidenceBoundary.sessionCookie'),
		liveBackendGaps: stringList(record['liveBackendGaps'], 'journeyMap.evidenceBoundary.liveBackendGaps')
	};
}

export function validateJourneyMap(raw: unknown): JourneyMap {
	const root = asRecord(raw, 'journeyMap');
	if (root['schemaVersion'] !== 1) throw new Error('journeyMap.schemaVersion must be 1');
	if (root['journey'] !== 'nntune-library-likes') {
		throw new Error('journeyMap.journey must be nntune-library-likes');
	}
	const lastVerifiedVersion = nonEmptyString(root['lastVerifiedVersion'], 'journeyMap.lastVerifiedVersion');
	if (!VALID_COMMIT.test(lastVerifiedVersion)) {
		throw new Error('journeyMap.lastVerifiedVersion must be a full 40-char git SHA');
	}
	const evidenceBoundary = parseEvidenceBoundary(root['evidenceBoundary']);

	const accountsRecord = asRecord(root['accounts'], 'journeyMap.accounts');
	const a = parseAccount(accountsRecord['a'], 'member-a', 'journeyMap.accounts.a');
	const b = parseAccount(accountsRecord['b'], 'member-b', 'journeyMap.accounts.b');
	if (a.email === b.email || a.magicToken === b.magicToken || a.sessionBinding === b.sessionBinding) {
		throw new Error('journeyMap.accounts.a and b must have distinct emails, tokens, and session bindings');
	}

	const tracksRecord = asRecord(root['tracks'], 'journeyMap.tracks');
	const primary = parseTrack(tracksRecord['primary'], 'journeyMap.tracks.primary');
	const control = parseTrack(tracksRecord['control'], 'journeyMap.tracks.control');
	if (primary.id === control.id || primary.likeTargetId === control.likeTargetId || primary.title === control.title) {
		throw new Error('journeyMap.tracks.primary and control must be distinct');
	}

	if (!Array.isArray(root['steps'])) throw new Error('journeyMap.steps must be an array');
	const steps = root['steps'].map((entry, index): JourneyStep => {
		const step = asRecord(entry, `journeyMap.steps[${index}]`);
		const actor = nonEmptyString(step['actor'], `journeyMap.steps[${index}].actor`);
		if (actor !== 'member-a' && actor !== 'member-b') {
			throw new Error(`journeyMap.steps[${index}].actor must be member-a or member-b`);
		}
		return {
			id: nonEmptyString(step['id'], `journeyMap.steps[${index}].id`),
			actor,
			routes: stringList(step['routes'], `journeyMap.steps[${index}].routes`),
			action: nonEmptyString(step['action'], `journeyMap.steps[${index}].action`),
			visibleOutcome: nonEmptyString(step['visibleOutcome'], `journeyMap.steps[${index}].visibleOutcome`)
		};
	});

	if (steps.length !== REQUIRED_STEPS.length) {
		throw new Error(
			`journeyMap.steps must list the ${REQUIRED_STEPS.length} executed steps exactly once (got ${steps.length})`
		);
	}
	for (let index = 0; index < REQUIRED_STEPS.length; index++) {
		const expected = REQUIRED_STEPS[index]!;
		const actual = steps[index]!;
		if (actual.id !== expected.id) {
			throw new Error(`journeyMap.steps[${index}].id must be ${expected.id} (got ${actual.id})`);
		}
		if (actual.actor !== expected.actor) {
			throw new Error(`journeyMap.steps[${index}].actor for ${expected.id} must be ${expected.actor} (got ${actual.actor})`);
		}
	}

	const cleanupRecord = asRecord(root['cleanup'], 'journeyMap.cleanup');
	const cleanupActor = nonEmptyString(cleanupRecord['actor'], 'journeyMap.cleanup.actor');
	if (cleanupActor !== 'member-a') throw new Error('journeyMap.cleanup.actor must be member-a');

	return {
		schemaVersion: 1,
		journey: 'nntune-library-likes',
		goal: nonEmptyString(root['goal'], 'journeyMap.goal'),
		lastVerifiedVersion,
		evidenceBoundary,
		accounts: { a, b },
		tracks: { primary, control },
		reusedAssets: stringList(root['reusedAssets'], 'journeyMap.reusedAssets'),
		setup: stringList(root['setup'], 'journeyMap.setup'),
		steps,
		cleanup: {
			actor: 'member-a',
			action: nonEmptyString(cleanupRecord['action'], 'journeyMap.cleanup.action'),
			visibleOutcome: nonEmptyString(cleanupRecord['visibleOutcome'], 'journeyMap.cleanup.visibleOutcome')
		},
		uncoveredFeatures: stringList(root['uncoveredFeatures'], 'journeyMap.uncoveredFeatures'),
		undo: nonEmptyString(root['undo'], 'journeyMap.undo')
	};
}

function isLikedPageEmpty(observation: SurfaceObservation): boolean {
	return (
		observation.likedPageEmptyVisible &&
		observation.likedPageRowCount === 0 &&
		!observation.likedPageShowsTrack
	);
}

function isLikedPageOnlyPrimary(observation: SurfaceObservation): boolean {
	return (
		observation.likedPageShowsTrack &&
		observation.likedPageRowCount === 1 &&
		!observation.likedPageEmptyVisible
	);
}

function writesMatchExpected(map: JourneyMap, writes: readonly WriteEvent[]): boolean {
	const expectedWrites: readonly WriteEvent[] = [
		{ accountId: map.accounts.a.id, method: 'PUT', targetId: map.tracks.primary.likeTargetId, bindingMatched: true },
		{ accountId: map.accounts.a.id, method: 'DELETE', targetId: map.tracks.primary.likeTargetId, bindingMatched: true }
	];
	return (
		writes.length === expectedWrites.length &&
		writes.every((write, index) => {
			const expected = expectedWrites[index]!;
			return (
				write.accountId === expected.accountId &&
				write.method === expected.method &&
				write.targetId === expected.targetId &&
				write.bindingMatched === expected.bindingMatched
			);
		})
	);
}

export function evaluateJourney(map: JourneyMap, observation: JourneyObservation): VerificationResult {
	const failures: VerificationFailure[] = [];
	const push = (code: VerificationFailureCode, message: string) => {
		failures.push({ code, message });
	};

	if (observation.initialA.tracksHeartPressed || !isLikedPageEmpty(observation.initialA)) {
		push(
			'initial-state-dirty',
			`Member A did not start with an empty Liked Songs state (tracksHeart=${observation.initialA.tracksHeartPressed}, likedPageShows=${observation.initialA.likedPageShowsTrack}, rows=${observation.initialA.likedPageRowCount}, emptyVisible=${observation.initialA.likedPageEmptyVisible}).`
		);
	}

	if (!observation.afterLikeA.tracksHeartPressed) {
		push('like-not-applied', 'Clicking Like as Member A did not activate the heart on /library/tracks.');
	}

	if (!observation.afterReloadA.tracksHeartPressed || !observation.afterReloadA.likedPageShowsTrack) {
		push(
			'lost-like-after-reload',
			`Member A lost the like after reload (tracksHeart=${observation.afterReloadA.tracksHeartPressed}, likedPage=${observation.afterReloadA.likedPageShowsTrack}).`
		);
	} else if (!isLikedPageOnlyPrimary(observation.afterReloadA)) {
		push(
			'unexpected-liked-rows',
			`Member A Liked Songs after reload did not show only the primary track (rows=${observation.afterReloadA.likedPageRowCount}, emptyVisible=${observation.afterReloadA.likedPageEmptyVisible}).`
		);
	}

	if (observation.asB.tracksHeartPressed || !isLikedPageEmpty(observation.asB)) {
		push(
			'wrong-account-like-shown',
			`Member B did not see an empty Liked Songs state (tracksHeart=${observation.asB.tracksHeartPressed}, likedPageShows=${observation.asB.likedPageShowsTrack}, rows=${observation.asB.likedPageRowCount}, emptyVisible=${observation.asB.likedPageEmptyVisible}).`
		);
	}

	if (!observation.returnedA.tracksHeartPressed || !observation.returnedA.likedPageShowsTrack) {
		push(
			'lost-like-after-return',
			`Member A did not see the persisted like after returning from Member B (tracksHeart=${observation.returnedA.tracksHeartPressed}, likedPage=${observation.returnedA.likedPageShowsTrack}).`
		);
	} else if (!isLikedPageOnlyPrimary(observation.returnedA)) {
		push(
			'unexpected-liked-rows',
			`Member A Liked Songs after return did not show only the primary track (rows=${observation.returnedA.likedPageRowCount}, emptyVisible=${observation.returnedA.likedPageEmptyVisible}).`
		);
	}

	if (observation.afterCleanupA.tracksHeartPressed || !isLikedPageEmpty(observation.afterCleanupA)) {
		push(
			'cleanup-not-restored',
			`Cleanup did not restore an empty Liked Songs state (tracksHeart=${observation.afterCleanupA.tracksHeartPressed}, likedPageShows=${observation.afterCleanupA.likedPageShowsTrack}, rows=${observation.afterCleanupA.likedPageRowCount}, emptyVisible=${observation.afterCleanupA.likedPageEmptyVisible}).`
		);
	}

	const controlMutated = [
		observation.initialA.controlHeartPressed,
		observation.afterLikeA.controlHeartPressed,
		observation.afterReloadA.controlHeartPressed,
		observation.asB.controlHeartPressed,
		observation.returnedA.controlHeartPressed,
		observation.afterCleanupA.controlHeartPressed
	].some(Boolean);
	if (controlMutated) {
		push('control-track-mutated', `Control track ${map.tracks.control.title} became liked unexpectedly.`);
	}

	if (!writesMatchExpected(map, observation.writes)) {
		push('unexpected-write', `Expected [PUT, DELETE] by ${map.accounts.a.id} with matched session binding.`);
	}

	if (observation.unexpectedRequests.length > 0) {
		push('unexpected-network', `Observed unexpected requests: ${observation.unexpectedRequests.join(', ')}`);
	}

	return failures.length === 0 ? { ok: true, failures: [] } : { ok: false, failures };
}

export function evaluateCrossTabSwitch(map: JourneyMap, observation: CrossTabObservation): VerificationResult {
	const failures: VerificationFailure[] = [];
	const push = (code: VerificationFailureCode, message: string) => {
		failures.push({ code, message });
	};

	if (!observation.invalidatedOpenTab) {
		push('wrong-account-like-shown', 'Member A open Liked Songs tab was not invalidated after Member B signed in.');
	}

	if (observation.asB.tracksHeartPressed || !isLikedPageEmpty(observation.asB)) {
		push(
			'wrong-account-like-shown',
			`Member B did not see an empty Liked Songs state in the second tab (tracksHeart=${observation.asB.tracksHeartPressed}, likedPageShows=${observation.asB.likedPageShowsTrack}, rows=${observation.asB.likedPageRowCount}, emptyVisible=${observation.asB.likedPageEmptyVisible}).`
		);
	}

	if (!observation.returnedA.tracksHeartPressed || !observation.returnedA.likedPageShowsTrack) {
		push(
			'lost-like-after-return',
			`Member A lost the like after switching to Member B in another tab and returning (tracksHeart=${observation.returnedA.tracksHeartPressed}, likedPage=${observation.returnedA.likedPageShowsTrack}).`
		);
	} else if (!isLikedPageOnlyPrimary(observation.returnedA)) {
		push(
			'unexpected-liked-rows',
			`Member A Liked Songs after cross-tab return did not show only the primary track (rows=${observation.returnedA.likedPageRowCount}, emptyVisible=${observation.returnedA.likedPageEmptyVisible}).`
		);
	}

	if (observation.afterCleanupA.tracksHeartPressed || !isLikedPageEmpty(observation.afterCleanupA)) {
		push(
			'cleanup-not-restored',
			`Cross-tab cleanup did not restore an empty Liked Songs state (tracksHeart=${observation.afterCleanupA.tracksHeartPressed}, likedPageShows=${observation.afterCleanupA.likedPageShowsTrack}, rows=${observation.afterCleanupA.likedPageRowCount}, emptyVisible=${observation.afterCleanupA.likedPageEmptyVisible}).`
		);
	}

	const controlMutated = [
		observation.asB.controlHeartPressed,
		observation.returnedA.controlHeartPressed,
		observation.afterCleanupA.controlHeartPressed
	].some(Boolean);
	if (controlMutated) {
		push('control-track-mutated', `Control track ${map.tracks.control.title} became liked unexpectedly during cross-tab switch.`);
	}

	if (!writesMatchExpected(map, observation.writes)) {
		push('unexpected-write', `Expected [PUT, DELETE] by ${map.accounts.a.id} with matched session binding.`);
	}

	if (observation.unexpectedRequests.length > 0) {
		push('unexpected-network', `Observed unexpected requests: ${observation.unexpectedRequests.join(', ')}`);
	}

	return failures.length === 0 ? { ok: true, failures: [] } : { ok: false, failures };
}
