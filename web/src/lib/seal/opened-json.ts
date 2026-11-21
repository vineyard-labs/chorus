// JSON plaintext is shared by the page and worker. Keep this file independent of the app and wasm.
export const MAX_DEPTH = 126;
export const LONE_SURROGATE = /[\uD800-\uDBFF](?![\uDC00-\uDFFF])|(?<![\uD800-\uDBFF])[\uDC00-\uDFFF]/;

export function parseOpenedJson(source: string): unknown {
  let value: unknown = JSON.parse(source);

  // JSON.parse establishes the grammar and keeps the last value for a duplicate member, as Rust
  // does. Check every source token separately because even an overwritten value must parse in Rust.
  const tokens = /["[\]{}]|-?\d+(?:\.\d+)?(?:[eE][+-]?\d+)?/g;
  const stringDelimiters = /["\\]/g;
  let depth = 0;
  let copiedThrough = 0;
  const rewritten: string[] = [];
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
      default: {
        const parsed = Number(token);
        // Near overflow the default serde_json parser rounds its u64 significand before scaling
        // it. Number(token) rounds only once, so either parser can overflow when the other does not.
        if (Math.abs(parsed) < Number.MAX_VALUE / 2) break;
        const core = numberNearOverflow(token);
        if (!Number.isFinite(core)) throw new SyntaxError('number out of range');
        if (!Number.isFinite(parsed)) {
          rewritten.push(source.slice(copiedThrough, match.index), String(core));
          copiedThrough = tokens.lastIndex;
        }
      }
    }
  }
  if (copiedThrough > 0) {
    rewritten.push(source.slice(copiedThrough));
    value = JSON.parse(rewritten.join(''));
  }
  checkDepth(value, 0);
  return value;
}

const U64_MAX = 0xffff_ffff_ffff_ffffn;

function numberNearOverflow(token: string): number {
  const negative = token.startsWith('-');
  const [mantissa, explicitExponent = '0'] = (negative ? token.slice(1) : token).split(/[eE]/);
  const [whole, fraction = ''] = mantissa.split('.');
  let significand = 0n;
  let wholeDigits = 0;
  for (const digit of whole) {
    const next = significand * 10n + BigInt(digit);
    if (next > U64_MAX) break;
    significand = next;
    wholeDigits++;
  }
  let fractionalDigits = 0;
  for (const digit of fraction) {
    const next = significand * 10n + BigInt(digit);
    if (next > U64_MAX) break;
    significand = next;
    fractionalDigits++;
  }

  const exponent = Number(explicitExponent) + whole.length - wholeDigits - fractionalDigits;
  // serde_json uses a table of nearest-double powers of ten, then a floating-point multiply.
  // A number approaching overflow always has a positive exponent after the u64 capture.
  const magnitude = exponent > 308 ? Infinity : Number(significand) * Number('1e' + exponent);
  return negative ? -magnitude : magnitude;
}

// Core applies its plaintext limit after deserialization, only to members that survived.
function checkDepth(value: unknown, depth: number): void {
  if (value === null || typeof value !== 'object') return;
  if (depth >= MAX_DEPTH) throw new SyntaxError('sealed value nesting limit');
  for (const member of Object.values(value)) checkDepth(member, depth + 1);
}
