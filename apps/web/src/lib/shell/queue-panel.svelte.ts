/** Shell right-panel state shared by the player bar, the player and queue-hosting routes. */
export const shellQueue = $state({
	/** The member wants the queue beside the page. */
	open: false,
	/** The member wants the Now playing view beside the page; it covers any queue in the slot. */
	nowPlaying: false,
	/** A route draws the queue itself (Library, /queue), so the shell panel stays out of the slot. */
	hosted: false,
	/** Wide enough for a side panel; narrower screens use /queue. */
	wide: true
});
