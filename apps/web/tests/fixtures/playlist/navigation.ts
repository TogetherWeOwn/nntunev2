// This standalone fixture has no router; the destination is left where tests can read it.
export async function goto(url: string): Promise<void> {
	(window as unknown as { __went?: string }).__went = url;
}
export const afterNavigate = () => {}, beforeNavigate = () => {};
