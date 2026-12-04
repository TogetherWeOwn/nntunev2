// Only a mounted browser player needs to survive navigation away from the
// routes that create it. Route preloads and SSR must not claim ownership.
let mounted = 0;

export function hasMountedAppPlayer(): boolean {
	return mounted > 0;
}

export function registerAppPlayerMount(): () => void {
	mounted += 1;
	return () => { mounted -= 1; };
}
