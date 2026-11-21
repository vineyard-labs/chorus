// JSON plaintext is shared by the page and worker. Keep this file independent of the app and wasm.
export const MAX_DEPTH = 126;
export const LONE_SURROGATE = /[\uD800-\uDBFF](?![\uDC00-\uDFFF])|(?<![\uD800-\uDBFF])[\uDC00-\uDFFF]/;

export function parseOpenedJson(source: string): unknown {
  const value: unknown = JSON.parse(source);

  // JSON.parse establishes the grammar and keeps the last value for a duplicate member, as Rust
  // does. Check every source token separately because even an overwritten value must parse in Rust.
  const tokens = /["[\]{}]|-?\d+(?:\.\d+)?(?:[eE][+-]?\d+)?/g;
  const stringDelimiters = /["\\]/g;
  let depth = 0;
  for (let match = tokens.exec(source); match; match = tokens.exec(source)) {
    const token = match[0];
    switch (token) {
      case '"': {
        stringDelimiters.lastIndex = tokens.lastIndex;
        let end = stringDelimiters.exec(source)!;
        while (end[0] === '\\') {
          stringDelimiters.lastIndex++;
          end = stringDelimiters.exec(source)!;
        }
        tokens.lastIndex = stringDelimiters.lastIndex;
        const text: string = JSON.parse(source.slice(match.index, tokens.lastIndex));
        if (LONE_SURROGATE.test(text)) throw new SyntaxError('invalid surrogate');
        break;
      }
      case '[':
      case '{':
        // serde_json starts with a budget of 128 and refuses a container that exhausts it.
        if (++depth > MAX_DEPTH + 1) throw new SyntaxError('JSON recursion limit');
        break;
      case ']':
      case '}':
        depth--;
        break;
      default:
        if (!Number.isFinite(Number(token))) throw new SyntaxError('number out of range');
    }
  }
  checkDepth(value, 0);
  return value;
}

// Core applies its plaintext limit after deserialization, only to members that survived.
function checkDepth(value: unknown, depth: number): void {
  if (value === null || typeof value !== 'object') return;
  if (depth >= MAX_DEPTH) throw new SyntaxError('sealed value nesting limit');
  for (const member of Object.values(value)) checkDepth(member, depth + 1);
}
