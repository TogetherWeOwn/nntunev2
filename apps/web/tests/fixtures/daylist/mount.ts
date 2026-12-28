import { mount } from 'svelte';
import Harness from './Harness.svelte';
import { memberPlaylists } from '#lib/library/member-playlists.svelte.js';
import '../../../src/app.css';

// Resolves once the page has the playlists it asked for.
(window as unknown as { __playlists?: () => Promise<void> }).__playlists = memberPlaylists.load;

mount(Harness, { target: document.getElementById('app')! });
