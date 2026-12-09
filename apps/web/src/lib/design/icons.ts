/**
 * Inline-SVG icon subset for the shell and player (R1/R2 surfaces).
 * 24-unit grid, `currentColor`: stroked chrome at weight 2 with round
 * caps; solid fills for transport glyphs, dots and the liked heart.
 * Names follow the open-licensed sets in the design spec; every stencil
 * is drawn for this project. Render through `Icon.svelte`. The six
 * R3/R4 stencils (radio, devices, share, link, picture-in-picture,
 * captions) land with their surfaces; the budget test below guards the
 * cap when they do. English fallback names live in `./strings.js`.
 */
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
	'lyrics',
	'maximize',
	'more-horizontal',
	'download',
	'upload',
	'clock',
	'timer',
	'folder',
	'alert-triangle',
	'refresh-cw',
	'video',
	'mark',
	'moon',
	'sun',
	'house-filled',
	'search-filled',
	'library-filled',
	'monitor-speaker',
	'smartphone',
	'tablet'
] as const;

export type IconName = (typeof ICON_NAMES)[number];

const SPK = '<path d="M4 9.5v5h3.5L12 18.5v-13L7.5 9.5H4z"/>';
const F = ' fill="currentColor" stroke="none"';
const HEART =
	'<path d="M12 20.5C7 16.5 3 13.2 3 9.3 3 6.4 5.2 4.5 7.7 4.5c1.7 0 3.3.9 4.3 2.4 1-1.5 2.6-2.4 4.3-2.4 2.5 0 4.7 1.9 4.7 4.8 0 3.9-4 7.2-9 11.2z"/>';

export const ICON_PATHS: Record<IconName, string> = {
	play: `<path d="M7 4.5v15l13-7.5z"${F}/>`,
	pause: `<rect x="6" y="5" width="4" height="14" rx="1"${F}/><rect x="14" y="5" width="4" height="14" rx="1"${F}/>`,
	'skip-back': `<path d="M5 5h2.5v14H5z"${F}/><path d="M19 5v14L9.5 12z"${F}/>`,
	'skip-forward': `<path d="M16.5 5H19v14h-2.5z"${F}/><path d="M5 5v14l9.5-7z"${F}/>`,
	shuffle:
		'<path d="M3 6h2c5 0 9 12 14 12h2"/><path d="m18 15 3 3-3 3"/><path d="M3 18h2c5 0 9-12 14-12h2"/><path d="m18 3 3 3-3 3"/>',
	repeat:
		'<path d="m17 2 4 4-4 4"/><path d="M3 11V10a4 4 0 0 1 4-4h14"/><path d="m7 22-4-4 4-4"/><path d="M21 13v1a4 4 0 0 1-4 4H3"/>',
	'repeat-1':
		'<path d="m17 2 4 4-4 4"/><path d="M3 11V10a4 4 0 0 1 4-4h14"/><path d="m7 22-4-4 4-4"/><path d="M21 13v1a4 4 0 0 1-4 4H3"/><path d="M11 10h1v4"/>',
	heart: HEART,
	'heart-filled': HEART.replace('<path', `<path${F}`),
	plus: '<path d="M12 5v14M5 12h14"/>',
	check: '<path d="m4.5 12.5 5 5 10-11"/>',
	x: '<path d="M6 6l12 12M18 6 6 18"/>',
	'chevron-left': '<path d="m14.5 6-6 6 6 6"/>',
	'chevron-right': '<path d="m9.5 6 6 6-6 6"/>',
	'chevron-down': '<path d="m6 9.5 6 6 6-6"/>',
	'arrow-left': '<path d="M19 12H5"/><path d="m11 6-6 6 6 6"/>',
	'arrow-right': '<path d="M5 12h14"/><path d="m13 6 6 6-6 6"/>',
	search: '<circle cx="11" cy="11" r="7"/><path d="m20 20-3.8-3.8"/>',
	house: '<path d="m4 11 8-7 8 7"/><path d="M6 9.5V20h12V9.5"/>',
	library: '<path d="M4 3.5h16V21H4z"/><path d="M4 17.5h16"/><path d="M8.5 3.5V17.5M12.5 3.5V17.5"/><path d="M15.5 7v10.5"/>',
	'list-music':
		'<path d="M3.5 6h11M3.5 10h7M3.5 14h11M3.5 18h7"/><path d="M18 14v6"/><circle cx="16" cy="20" r="2"/>',
	'disc-3': '<circle cx="12" cy="12" r="9"/><circle cx="12" cy="12" r="2"/>',
	'mic-vocal':
		'<rect x="9" y="3" width="6" height="11" rx="3"/><path d="M5.5 11a6.5 6.5 0 0 0 13 0"/><path d="M12 17.5V21"/>',
	user: '<circle cx="12" cy="8" r="3.5"/><path d="M5 20a7 7 0 0 1 14 0"/>',
	'volume-2': `${SPK}<path d="M15.5 9.5a4 4 0 0 1 0 5"/><path d="M18 7a7.5 7.5 0 0 1 0 10"/>`,
	'volume-x': `${SPK}<path d="m16 9.5 5 5M21 9.5l-5 5"/>`,
	lyrics: '<path d="M4 6h16M4 10h16M4 14h10M4 18h7"/>',
	maximize: '<path d="M8 3.5H3.5V8M16 3.5h4.5V8M8 20.5H3.5V16M16 20.5h4.5V16"/>',
	'more-horizontal': `<path d="M5.5 12h.01M12 12h.01M18.5 12h.01" stroke-width="2.8"/>`,
	download: '<path d="M12 3.5V15"/><path d="m7 10.5 5 5 5-5"/><path d="M4.5 20.5h15"/>',
	upload: '<path d="M12 15V3.5"/><path d="m7 8 5-5 5 5"/><path d="M4.5 20.5h15"/>',
	clock: '<circle cx="12" cy="12" r="8.5"/><path d="M12 7.5V12l3 2"/>',
	timer: '<circle cx="12" cy="13" r="7.5"/><path d="M12 9.5V13l2.5 1.5"/><path d="M9.5 2.5h5"/>',
	folder:
		'<path d="M3.5 6.5A1.5 1.5 0 0 1 5 5h5l2 2.5h7A1.5 1.5 0 0 1 20.5 9v9a1.5 1.5 0 0 1-1.5 1.5H5A1.5 1.5 0 0 1 3.5 18z"/>',
	'alert-triangle': '<path d="M12 3.5 22 20H2z"/><path d="M12 9.5V14"/><path d="M12 17.2v.3"/>',
	'refresh-cw':
		'<path d="M20 12a8 8 0 0 1-14.2 5M4 12a8 8 0 0 1 14.2-5"/><path d="M18.5 3.5v4h-4M5.5 20.5v-4h4"/>',
	video: '<rect x="2.5" y="6.5" width="13" height="11" rx="2"/><path d="m15.5 10.5 6-3v9l-6-3"/>',
	mark: '<path d="M4 15V9m5 10V5m5 11V3m5 11V7" stroke-width="2.15"/>',
	moon: '<path d="M20.6 14.7A8.6 8.6 0 0 1 9.3 3.4a8.8 8.8 0 1 0 11.3 11.3Z"/>',
	sun: '<circle cx="12" cy="12" r="3.5"/><path d="M12 2v2m0 16v2M2 12h2m16 0h2M5 5l1.5 1.5m11 11L19 19M5 19l1.5-1.5m11-11L19 5"/>',
	'house-filled': `<path d="M12 3 2.8 11.2h2.7V21h5v-5.5h3V21h5v-9.8h2.7z"${F}/>`,
	'search-filled': '<circle cx="11" cy="11" r="7" stroke-width="3"/><path d="m20 20-3.8-3.8" stroke-width="3"/>',
	'library-filled': `<path d="M4 3.5h3.5V21H4zM9.5 3.5H13V21H9.5zM15.2 4.6l3.3-.9 3 16.5-3.3.9z"${F}/>`,
	'monitor-speaker': '<rect x="3" y="4" width="18" height="12" rx="2"/><path d="M8 20h8M12 16v4"/>',
	smartphone: '<rect x="7" y="2.5" width="10" height="19" rx="2"/><path d="M11 18.5h2"/>',
	tablet: '<rect x="4.5" y="3" width="15" height="18" rx="2"/><path d="M11 18h2"/>'
};
