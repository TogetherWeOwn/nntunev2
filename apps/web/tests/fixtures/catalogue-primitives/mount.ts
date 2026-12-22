import { mount } from 'svelte';
import Harness from './Harness.svelte';
import '../../../src/app.css';
import '../../../src/lib/design/signed-in.css';

mount(Harness, { target: document.getElementById('app')! });
