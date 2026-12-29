import { expect, type BrowserContext, type Locator, type Page } from './playwright.ts';
import { PRIVATE_MUSIC } from '../../e2e/helpers/private-music-journey.js';
import type {
	CrossTabObservation,
	FaultMode,
	JourneyMap,
	JourneyObservation,
	SurfaceObservation,
	SyntheticAccount,
	SyntheticTrack
} from './model.ts';
import { wireSyntheticLibraryApi } from './synthetic-api.ts';

function trackLikeButton(page: Page, track: SyntheticTrack): Locator {
	return page
		.getByTestId(PRIVATE_MUSIC.library.item)
		.and(page.locator(`[${PRIVATE_MUSIC.library.id}="${track.id}"]`))
		.getByRole('button', { name: `Like ${track.title}`, exact: true });
}

async function signInAs(page: Page, origin: string, account: SyntheticAccount): Promise<void> {
	await page.goto(`${origin}/auth/magic?token=${encodeURIComponent(account.magicToken)}`);
	await page.getByRole('button', { name: /sign in with this link/i }).click();
	await page.waitForURL('**/library');
}

async function signOut(page: Page): Promise<void> {
	await page.getByRole('button', { name: 'Account menu', exact: true }).click();
	await page.getByRole('menuitem', { name: 'Sign out', exact: true }).click();
	await page.waitForURL('**/login');
}

async function waitForTracksReady(page: Page, map: JourneyMap): Promise<{ primary: Locator; control: Locator }> {
	const primary = trackLikeButton(page, map.tracks.primary);
	const control = trackLikeButton(page, map.tracks.control);
	await expect(primary).toBeVisible();
	await expect(primary).toHaveAttribute('aria-disabled', 'false');
	await expect(control).toBeVisible();
	await expect(control).toHaveAttribute('aria-disabled', 'false');
	return { primary, control };
}

async function readTracksState(page: Page, map: JourneyMap): Promise<{
	tracksHeartPressed: boolean;
	controlHeartPressed: boolean;
}> {
	const { primary, control } = await waitForTracksReady(page, map);
	return {
		tracksHeartPressed: (await primary.getAttribute('aria-pressed')) === 'true',
		controlHeartPressed: (await control.getAttribute('aria-pressed')) === 'true'
	};
}

async function readLikedPageState(page: Page, origin: string, map: JourneyMap): Promise<{
	likedPageShowsTrack: boolean;
	likedPageRowCount: number;
	likedPageEmptyVisible: boolean;
}> {
	await page.goto(`${origin}/library/liked`);
	return inspectLikedPage(page, map);
}

export async function inspectLikedPage(page: Page, map: JourneyMap) {
	const main = page.getByRole('main');
	const empty = main.getByText('Nothing liked yet', { exact: true });
	const listRows = main.getByRole('list', { name: 'Liked Songs', exact: true }).getByRole('listitem');
	const anyMainRows = main.getByRole('listitem');
	await expect(empty.or(anyMainRows.first())).toBeVisible();
	const primary = map.tracks.primary;
	const title = listRows.and(main.locator(`[data-id="${primary.id}"]`)).locator('.title-cell .title');
	const [likedPageEmptyVisible, mainRowCount, listRowCount] = await Promise.all([
		empty.isVisible(),
		anyMainRows.count(),
		listRows.count()
	]);
	return {
		likedPageShowsTrack: (await title.isVisible()) && (await title.innerText()) === primary.title,
		likedPageRowCount: Math.max(mainRowCount, listRowCount),
		likedPageEmptyVisible
	};
}

async function observeAccountSurfaces(
	page: Page,
	origin: string,
	map: JourneyMap,
	mode: 'goto' | 'reload'
): Promise<SurfaceObservation> {
	if (mode === 'reload') {
		await page.reload();
	} else {
		await page.goto(`${origin}${PRIVATE_MUSIC.library.path}`);
	}
	const { tracksHeartPressed, controlHeartPressed } = await readTracksState(page, map);
	const { likedPageShowsTrack, likedPageRowCount, likedPageEmptyVisible } = await readLikedPageState(page, origin, map);
	return {
		tracksHeartPressed,
		likedPageShowsTrack,
		likedPageRowCount,
		likedPageEmptyVisible,
		controlHeartPressed
	};
}

async function togglePrimaryLike(
	page: Page,
	origin: string,
	map: JourneyMap,
	expectedMethod: 'PUT' | 'DELETE'
): Promise<{ tracksHeartPressed: boolean; controlHeartPressed: boolean }> {
	const { primary } = await waitForTracksReady(page, map);
	const mutationUrl = `${origin}/v1/me/likes/track/${map.tracks.primary.likeTargetId}`;
	const responsePromise = page.waitForResponse(
		(response) => response.url() === mutationUrl && response.request().method() === expectedMethod
	);
	await primary.click();
	const response = await responsePromise;
	expect(response.status()).toBe(200);
	await expect(primary).toHaveAttribute('aria-disabled', 'false');
	await expect(primary).toHaveAttribute('aria-pressed', expectedMethod === 'PUT' ? 'true' : 'false');
	return readTracksState(page, map);
}

export interface JourneyRunOptions {
	readonly fault?: FaultMode;
	readonly beforeSignInHook?: (page: Page) => Promise<void>;
	readonly afterLikeHook?: (page: Page) => Promise<void>;
}

export async function runLibraryLikesJourney(
	page: Page,
	context: BrowserContext,
	origin: string,
	map: JourneyMap,
	options: FaultMode | JourneyRunOptions = { kind: 'none' }
): Promise<JourneyObservation> {
	const fault = 'kind' in options ? options : (options.fault ?? { kind: 'none' });
	const beforeSignInHook = 'kind' in options ? undefined : options.beforeSignInHook;
	const afterLikeHook = 'kind' in options ? undefined : options.afterLikeHook;
	const api = await wireSyntheticLibraryApi(context, origin, map, fault);
	let cleanupCompleted = false;

	try {
		if (beforeSignInHook) {
			await page.goto(`${origin}/login`);
			await beforeSignInHook(page);
		}
		await signInAs(page, origin, map.accounts.a);
		const initialA = await observeAccountSurfaces(page, origin, map, 'goto');

		await page.goto(`${origin}${PRIVATE_MUSIC.library.path}`);
		const afterLikeA = await togglePrimaryLike(page, origin, map, 'PUT');
		if (afterLikeHook) await afterLikeHook(page);
		const afterReloadA = await observeAccountSurfaces(page, origin, map, 'reload');

		await signOut(page);
		await signInAs(page, origin, map.accounts.b);
		const asB = await observeAccountSurfaces(page, origin, map, 'goto');

		await signOut(page);
		await signInAs(page, origin, map.accounts.a);
		const returnedA = await observeAccountSurfaces(page, origin, map, 'goto');

		await page.goto(`${origin}${PRIVATE_MUSIC.library.path}`);
		const beforeCleanup = await readTracksState(page, map);
		if (beforeCleanup.tracksHeartPressed) {
			await togglePrimaryLike(page, origin, map, 'DELETE');
		}
		const afterCleanupA = await observeAccountSurfaces(page, origin, map, 'reload');
		cleanupCompleted = true;

		return {
			initialA,
			afterLikeA,
			afterReloadA,
			asB,
			returnedA,
			afterCleanupA,
			writes: [...api.writes],
			unexpectedRequests: [...api.unexpectedRequests]
		};
	} finally {
		if (!cleanupCompleted && api.likedIdsFor(map.accounts.a.id).includes(map.tracks.primary.likeTargetId)) {
			try {
				await signInAs(page, origin, map.accounts.a);
				await page.goto(`${origin}${PRIVATE_MUSIC.library.path}`);
				const state = await readTracksState(page, map);
				if (state.tracksHeartPressed) {
					await togglePrimaryLike(page, origin, map, 'DELETE');
				}
			} catch {}
		}
	}
}

export interface CrossTabRunOptions {
	readonly fault?: FaultMode;
	readonly onMemberBPage?: (memberBPage: Page) => Promise<void>;
}

export async function runCrossTabSwitchCheck(
	page: Page,
	context: BrowserContext,
	origin: string,
	map: JourneyMap,
	options: CrossTabRunOptions = {}
): Promise<CrossTabObservation> {
	const fault = options.fault ?? { kind: 'none' };
	const api = await wireSyntheticLibraryApi(context, origin, map, fault);
	let cleanupCompleted = false;

	try {
		await signInAs(page, origin, map.accounts.a);
		await page.goto(`${origin}${PRIVATE_MUSIC.library.path}`);
		await togglePrimaryLike(page, origin, map, 'PUT');
		const likedBeforeSwitch = await readLikedPageState(page, origin, map);
		expect(likedBeforeSwitch).toEqual({
			likedPageShowsTrack: true,
			likedPageRowCount: 1,
			likedPageEmptyVisible: false
		});

		let invalidatedOpenTab = false;
		let asB: SurfaceObservation;
		const other = await context.newPage();
		try {
			await signInAs(other, origin, map.accounts.b);
			await expect(page.getByRole('main').getByRole('alert')).toContainText('Sign in to see your Liked Songs.');
			await expect(page.getByRole('main').getByRole('listitem')).toHaveCount(0);
			invalidatedOpenTab = (await page.getByRole('main').getByRole('listitem').count()) === 0;

			asB = await observeAccountSurfaces(other, origin, map, 'goto');
			if (options.onMemberBPage) await options.onMemberBPage(other);
			await signOut(other);
		} finally {
			await other.close();
		}

		await signInAs(page, origin, map.accounts.a);
		const returnedA = await observeAccountSurfaces(page, origin, map, 'goto');

		await page.goto(`${origin}${PRIVATE_MUSIC.library.path}`);
		const beforeCleanup = await readTracksState(page, map);
		if (beforeCleanup.tracksHeartPressed) {
			await togglePrimaryLike(page, origin, map, 'DELETE');
		}
		const afterCleanupA = await observeAccountSurfaces(page, origin, map, 'reload');
		cleanupCompleted = true;

		return {
			invalidatedOpenTab,
			asB,
			returnedA,
			afterCleanupA,
			writes: [...api.writes],
			unexpectedRequests: [...api.unexpectedRequests]
		};
	} finally {
		if (!cleanupCompleted && api.likedIdsFor(map.accounts.a.id).includes(map.tracks.primary.likeTargetId)) {
			try {
				await signInAs(page, origin, map.accounts.a);
				await page.goto(`${origin}${PRIVATE_MUSIC.library.path}`);
				const state = await readTracksState(page, map);
				if (state.tracksHeartPressed) {
					await togglePrimaryLike(page, origin, map, 'DELETE');
				}
			} catch {}
		}
	}
}
