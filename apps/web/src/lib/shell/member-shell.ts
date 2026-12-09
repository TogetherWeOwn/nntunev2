// What member routes add to the shell. The root layout imports this lazily and only off the public
// routes, so signed-out pages (/, /login) do not download the message catalogues. Evaluating it
// starts the app-lifetime listeners, which is why it must never run during SSR.
import { install } from './install.svelte.js';
import { preferences } from '../settings/preferences.svelte.js';

export { default as AccountMenuExtras } from './AccountMenuExtras.svelte';
export { t } from '../settings/preferences.svelte.js';

preferences.load();
install.listen();
