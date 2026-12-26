// Which lazy screens (lazy-screens.ts) are here already, so `Lazy` can show one in the same turn, as if it had never been
// kept out: even a file that was fetched answers `import()` only later.
import type { Component } from 'svelte';

// eslint-disable-next-line @typescript-eslint/no-explicit-any
export type LoadScreen = () => Promise<{ default: Component<any> }>;
const here = new Map<LoadScreen, Awaited<ReturnType<LoadScreen>>['default']>();

export const fetchScreen: (load: LoadScreen) => ReturnType<LoadScreen> = (load) => load().then((m) => { here.set(load, m.default); return m; });
export const fetchedScreen = (load: LoadScreen) => here.get(load);
