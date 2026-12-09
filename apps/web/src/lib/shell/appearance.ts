import { getContext, setContext, type Snippet } from 'svelte';
const key = Symbol('shell appearance');
export const getShellAppearance = () => getContext<(() => Snippet) | undefined>(key);
export const setShellAppearance = (appearance: () => Snippet) => setContext(key, appearance);

export type Appearance = 'system' | 'light' | 'dark';
