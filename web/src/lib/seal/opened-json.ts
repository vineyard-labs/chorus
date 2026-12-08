// JSON text reading is shared by the page and worker. Keep this file independent of the app and wasm.
// §3.4 (D-305): a sealed value nests at most 128 containers, counted on the plaintext's source as
// core's `parse_bounded` counts them, so a member a later duplicate overwrites counts too.
export const MAX_DEPTH = 128;
/**
 * `serde_json`'s own recursion budget, for the JSON text core reads with `from_str` itself rather
 * than through `parse_bounded`: an envelope (§3.1). It is one less than `MAX_DEPTH` because serde
 * counts the outermost value as a level too, so a text of 128 containers is refused where a sealed
 * plaintext's 128 are allowed (vectors `f7_envelope_unknown_member_depth_limit` at 127 containers
 * and `f7_envelope_unknown_member_too_deep` at 128; laneB F7, Opus 1).
 */
export const SERDE_DEPTH = 127;
export const LONE_SURROGATE = /[\uD800-\uDBFF](?![\uDC00-\uDFFF])|(?<![\uD800-\uDBFF])[\uDC00-\uDFFF]/;

/** The JSON value of a sealed plaintext, after the checks core's bounded parser applies (§3.4). */
export function parseOpenedJson(source: string): unknown {
  return serdeJson(source, MAX_DEPTH);
}

/**
 * The value `JSON.parse` gives for JSON text that core's `serde_json::from_str` reads, after
 * refusing every text serde refuses, so a reader of the source answers exactly as core does:
 *
 * - a lone surrogate in any string the source holds, including one a duplicate member overwrote and
 *   one `JSON.parse` would keep as an unpaired code unit (serde refuses the text, not the field);
 * - a number outside the range a double has, which serde refuses (`number out of range`);
 * - more than `containers` containers, counted on the source as serde counts them.
 *
 * What it cannot see is what the text itself lost before it was read: nothing here applies to a
 * value someone already parsed (laneB F7, Opus 1; see `docs/NOTES.md`).
 */
export function serdeJson(source: string, containers: number): unknown {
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
        // core counts the source's brackets before serde reads it (`parse_bounded`)
        if (++depth > containers) throw new SyntaxError('JSON nests too deep');
        break;
      case ']':
      case '}':
        depth--;
        break;
      default: {
        // An integer of at most 19 digits fits serde_json's u64 significand, which it keeps exactly;
        // both parsers then give the nearest double. Every other number goes through serde's own
        // conversion, which is not always the nearest double, and is rewritten where they differ.
        if (SHORT_INTEGER.test(token)) break;
        const core = serdeNumber(token);
        if (core === undefined) throw new SyntaxError('number out of range');
        if (!Object.is(core, Number(token))) {
          rewritten.push(source.slice(copiedThrough, match.index), Object.is(core, -0) ? '-0' : String(core));
          copiedThrough = tokens.lastIndex;
        }
      }
    }
  }
  if (copiedThrough > 0) {
    rewritten.push(source.slice(copiedThrough));
    value = JSON.parse(rewritten.join(''));
  }
  checkDepth(value, 0, containers);
  return value;
}

const SHORT_INTEGER = /^-?\d{1,19}$/;
const U64_MAX = 0xffff_ffff_ffff_ffffn;
const I32_MAX = 2 ** 31 - 1;
const I32_MIN = -(2 ** 31);

/**
 * The double serde_json 1.0.151 reads for a JSON number token (its default parser, without the
 * `float_roundtrip` feature, which nothing in the workspace enables), or `undefined` where it
 * refuses the token as out of range. Each step is `de.rs`'s:
 *
 * - the decimal digits accumulate into a u64 significand; at the first digit that would overflow
 *   it, the remaining whole digits each add one to the exponent, while fraction digits are still
 *   appended whenever they fit (so a fraction digit can follow dropped whole digits), and the first
 *   fraction digit that does not fit ends the significand;
 * - the explicit exponent is an i32: past it, a nonzero significand with a positive exponent is
 *   out of range and anything else is a signed zero; otherwise it is added with saturation;
 * - `f64_from_parts`: the significand rounds to a double, then one multiply or divide by the
 *   nearest double to 10^|e| (a table up to 1e308; past it, divide by 1e308 until it fits, and a
 *   zero stays zero). An infinite product is out of range.
 *
 * Plain integers that fit the u64 never reach here (`SHORT_INTEGER`, or the early return below):
 * serde keeps those exactly, and their nearest double is what JavaScript reads.
 */
export function serdeNumber(token: string): number | undefined {
  const negative = token.startsWith('-');
  const body = negative ? token.slice(1) : token;
  const e = body.search(/[eE]/);
  const mantissa = e < 0 ? body : body.slice(0, e);
  const exponentText = e < 0 ? undefined : body.slice(e + 1);
  const dot = mantissa.indexOf('.');
  const whole = dot < 0 ? mantissa : mantissa.slice(0, dot);
  const fraction = dot < 0 ? undefined : mantissa.slice(dot + 1);

  let significand = 0n;
  let used = 0;
  for (; used < whole.length; used++) {
    const next = significand * 10n + BigInt(whole.charCodeAt(used) - 48);
    if (next > U64_MAX) break;
    significand = next;
  }
  if (used === whole.length && fraction === undefined && exponentText === undefined) return Number(token);
  let exponent = whole.length - used;
  for (const digit of fraction ?? '') {
    const next = significand * 10n + BigInt(digit.charCodeAt(0) - 48);
    if (next > U64_MAX) break;
    significand = next;
    exponent--;
  }
  if (exponentText !== undefined) {
    const sign = exponentText[0];
    const positive = sign !== '-';
    const digits = sign === '+' || sign === '-' ? exponentText.slice(1) : exponentText;
    let explicit = 0;
    for (const digit of digits) {
      const d = digit.charCodeAt(0) - 48;
      if (explicit * 10 + d > I32_MAX) {
        if (significand !== 0n && positive) return undefined;
        return negative ? -0 : 0;
      }
      explicit = explicit * 10 + d;
    }
    exponent = Math.min(I32_MAX, Math.max(I32_MIN, positive ? exponent + explicit : exponent - explicit));
  }

  let f = Number(significand);
  for (;;) {
    const scale = Math.abs(exponent);
    if (scale <= 308) {
      const pow = Number(`1e${scale}`);
      if (exponent >= 0) {
        f *= pow;
        if (!Number.isFinite(f)) return undefined;
      } else {
        f /= pow;
      }
      break;
    }
    if (f === 0) break;
    if (exponent >= 0) return undefined;
    f /= 1e308;
    exponent += 308;
  }
  return negative ? -f : f;
}

// Core applies its plaintext limit after deserialization, only to members that survived.
function checkDepth(value: unknown, depth: number, containers: number): void {
  if (value === null || typeof value !== 'object') return;
  if (depth >= containers) throw new SyntaxError('sealed value nesting limit');
  for (const member of Object.values(value)) checkDepth(member, depth + 1, containers);
}
