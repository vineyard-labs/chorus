// A JSON array as `JSON.stringify` and core see it: shared by the page's and the worker's envelope
// parsers, so keep it free of the app and of wasm.

/**
 * The elements of an array, each own indexed data element read once, or `undefined` for anything
 * else: a value that is not an array, a hole, or an element behind an accessor. Iteration is not
 * used — an own or patched `Symbol.iterator` can yield values that differ from the indexed data,
 * which is what JSON text (and so the wasm check and core) carries.
 */
export function jsonElements(value: unknown): unknown[] | undefined {
  if (!Array.isArray(value)) return undefined;
  const n = (value as unknown[]).length;
  const out: unknown[] = [];
  for (let i = 0; i < n; i++) {
    const d = Object.getOwnPropertyDescriptor(value, i);
    if (!d || !('value' in d)) return undefined;
    out.push(d.value);
  }
  return out;
}
