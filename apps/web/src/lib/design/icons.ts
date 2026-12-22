export const ICON_NAMES = [
	'play',
	'pause',
	'skip-back',
	'skip-forward',
	'shuffle',
	'repeat',
	'repeat-1',
	'heart',
	'heart-filled',
	'plus',
	'check',
	'x',
	'chevron-left',
	'chevron-right',
	'chevron-down',
	'arrow-left',
	'arrow-right',
	'search',
	'house',
	'library',
	'list-music',
	'disc-3',
	'mic-vocal',
	'user',
	'volume-2',
	'volume-x',
	'maximize',
	'more-horizontal',
	'download',
	'upload',
	'clock',
	'timer',
	'folder',
	'alert-triangle',
	'refresh-cw',
	'mark',
	'moon',
	'sun',
	'pin',
	'house-filled'
] as const;

export type IconName = (typeof ICON_NAMES)[number];

const path = (d: string) => `<path d="${d}"/>`;
const circle = (x: number, y: number, r: number) => `<circle cx="${x}" cy="${y}" r="${r}"/>`;
const SPK = path('M4 9.5v5h3.5L12 18.5v-13L7.5 9.5H4z');
const F = ' fill="currentColor" stroke="none"';
const REPEAT = path('m17 2 4 4-4 4M3 11V10a4 4 0 0 1 4-4h14') + path('m7 22-4-4 4-4M21 13v1a4 4 0 0 1-4 4H3');
const HEART =
	path('M12 20.5C7 16.5 3 13.2 3 9.3 3 6.4 5.2 4.5 7.7 4.5c1.7 0 3.3.9 4.3 2.4 1-1.5 2.6-2.4 4.3-2.4 2.5 0 4.7 1.9 4.7 4.8 0 3.9-4 7.2-9 11.2z');

export const ICON_PATHS: Record<IconName, string> = {
	play: `<path d="M7 4.5v15l13-7.5z"${F}/>`,
	pause: `<rect x="6" y="5" width="4" height="14" rx="1"${F}/><rect x="14" y="5" width="4" height="14" rx="1"${F}/>`,
	'skip-back': `<path d="M5 5h2.5v14H5z"${F}/><path d="M19 5v14L9.5 12z"${F}/>`,
	'skip-forward': `<path d="M16.5 5H19v14h-2.5z"${F}/><path d="M5 5v14l9.5-7z"${F}/>`,
	shuffle:
		path('M3 6h2c5 0 9 12 14 12h2') + path('m18 15 3 3-3 3M3 18h2c5 0 9-12 14-12h2') + path('m18 3 3 3-3 3'),
	repeat: REPEAT,
	'repeat-1': REPEAT + path('M11 10h1v4'),
	heart: HEART,
	'heart-filled': HEART.replace('<path', `<path${F}`),
	plus: path('M12 5v14M5 12h14'),
	check: path('m4.5 12.5 5 5 10-11'),
	x: path('M6 6l12 12M18 6 6 18'),
	'chevron-left': path('m14.5 6-6 6 6 6'),
	'chevron-right': path('m9.5 6 6 6-6 6'),
	'chevron-down': path('m6 9.5 6 6 6-6'),
	'arrow-left': path('M19 12H5') + path('m11 6-6 6 6 6'),
	'arrow-right': path('M5 12h14') + path('m13 6 6 6-6 6'),
	search: circle(11, 11, 7) + path('m20 20-3.8-3.8'),
	house: path('m4 11 8-7 8 7M6 9.5V20h12V9.5'),
	library: path('M4 3.5h16V21H4zM4 17.5h16M8.5 3.5V17.5M12.5 3.5V17.5M15.5 7v10.5'),
	'list-music': path('M3.5 6h11M3.5 10h7M3.5 14h11M3.5 18h7M18 14v6') + circle(16, 20, 2),
	'disc-3': circle(12, 12, 9) + circle(12, 12, 2),
	'mic-vocal':
		'<rect x="9" y="3" width="6" height="11" rx="3"/>' + path('M5.5 11a6.5 6.5 0 0 0 13 0M12 17.5V21'),
	user: circle(12, 8, 3.5) + path('M5 20a7 7 0 0 1 14 0'),
	'volume-2': SPK + path('M15.5 9.5a4 4 0 0 1 0 5M18 7a7.5 7.5 0 0 1 0 10'),
	'volume-x': SPK + path('m16 9.5 5 5M21 9.5l-5 5'),
	maximize: path('M8 3.5H3.5V8M16 3.5h4.5V8M8 20.5H3.5V16M16 20.5h4.5V16'),
	'more-horizontal': `<path d="M5.5 12h.01M12 12h.01M18.5 12h.01" stroke-width="2.8"/>`,
	download: path('M12 3.5V15') + path('m7 10.5 5 5 5-5M4.5 20.5h15'),
	upload: path('M12 15V3.5') + path('m7 8 5-5 5 5M4.5 20.5h15'),
	clock: circle(12, 12, 8.5) + path('M12 7.5V12l3 2'),
	timer: circle(12, 13, 7.5) + path('M12 9.5V13l2.5 1.5M9.5 2.5h5'),
	folder:
		path('M3.5 6.5A1.5 1.5 0 0 1 5 5h5l2 2.5h7A1.5 1.5 0 0 1 20.5 9v9a1.5 1.5 0 0 1-1.5 1.5H5A1.5 1.5 0 0 1 3.5 18z'),
	'alert-triangle': path('M12 3.5 22 20H2zM12 9.5V14M12 17.2v.3'),
	'refresh-cw': path('M20 12a8 8 0 0 1-14.2 5M4 12a8 8 0 0 1 14.2-5M18.5 3.5v4h-4M5.5 20.5v-4h4'),
	mark: '<path d="M4 15V9m5 10V5m5 11V3m5 11V7" stroke-width="2.15"/>',
	moon: path('M20.6 14.7A8.6 8.6 0 0 1 9.3 3.4a8.8 8.8 0 1 0 11.3 11.3Z'),
	sun: circle(12, 12, 3.5) + path('M12 2v2m0 16v2M2 12h2m16 0h2M5 5l1.5 1.5m11 11L19 19M5 19l1.5-1.5m11-11L19 5'),
	pin: path('M9 3.5h6l-1 6 3 3.5H7l3-3.5zM12 13v7.5'),
	'house-filled': `<path d="M12 3 2.8 11.2h2.7V21h5v-5.5h3V21h5v-9.8h2.7z"${F}/>`,
};
