// See https://svelte.dev/docs/kit/types#app.d.ts
// for information about these interfaces
declare global {
	namespace App {
		interface Error {
			request_id?: string;
		}
		interface Locals {
			traceId?: string;
		}
		// interface PageData {}
		interface PageState {
			libraryShareOwner?: string;
			nowPlayingFromMini?: true;
		}
		// interface Platform {}
	}
}

export {};
