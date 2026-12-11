declare global {
	namespace App {
		interface PageState {
			libraryShareOwner?: string;
			nowPlayingFromMini?: true;
			showLyrics?: true;
		}
	}
}

export {};
