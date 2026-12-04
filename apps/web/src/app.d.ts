// See https://svelte.dev/docs/kit/types#app.d.ts
// for information about these interfaces
declare global {
	namespace App {
		// interface Error {}
		// interface Locals {}
		// interface PageData {}
		interface PageState {
			libraryShareOwner?: string;
			libraryAlbums?: true;
			nowPlayingFromMini?: true;
		}
		interface Platform {
			env?: { SESSION_API?: { fetch: typeof fetch } };
		}
	}
}

export {};
