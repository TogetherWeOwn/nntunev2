const path = (d: string) => `<path d="${d}"/>`;
const circle = (x: number, y: number, r: number) => `<circle cx="${x}" cy="${y}" r="${r}"/>`;
const F = ' fill="currentColor" stroke="none"';

// Keep the full icon catalog out of the root layout and error page.
export const SHELL_ICON_PATHS = {
	'chevron-left': path('m14.5 6-6 6 6 6'),
	'chevron-right': path('m9.5 6 6 6-6 6'),
	'chevron-down': path('m6 9.5 6 6 6-6'),
	'arrow-right': path('M5 12h14') + path('m13 6 6 6-6 6'),
	search: circle(11, 11, 7) + path('m20 20-3.8-3.8'),
	house: path('m4 11 8-7 8 7M6 9.5V20h12V9.5'),
	library: path('M4 3.5h16V21H4zM4 17.5h16M8.5 3.5V17.5M12.5 3.5V17.5M15.5 7v10.5'),
	user: circle(12, 8, 3.5) + path('M5 20a7 7 0 0 1 14 0'),
	'alert-triangle': path('M12 3.5 22 20H2zM12 9.5V14M12 17.2v.3'),
	mark: '<path d="M4 15V9m5 10V5m5 11V3m5 11V7" stroke-width="2.15"/>',
	moon: path('M20.6 14.7A8.6 8.6 0 0 1 9.3 3.4a8.8 8.8 0 1 0 11.3 11.3Z'),
	sun: circle(12, 12, 3.5) + path('M12 2v2m0 16v2M2 12h2m16 0h2M5 5l1.5 1.5m11 11L19 19M5 19l1.5-1.5m11-11L19 5'),
	'house-filled': `<path d="M12 3 2.8 11.2h2.7V21h5v-5.5h3V21h5v-9.8h2.7z"${F}/>`,
};
