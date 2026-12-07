import { readFileSync, readdirSync } from 'node:fs';
import { fileURLToPath } from 'node:url';
import { beforeAll, describe, expect, it } from 'vitest';
import { loadCore } from './index';
import { validateOp } from './pkg/chorus_wasm.js';

interface ValidateFixture {
  description: string;
  fn: string;
  args: string[];
  expect: string | { error: true; message?: string };
}

const dir = new URL('../../../../fixtures/validate/', import.meta.url);
const fixtures = readdirSync(dir)
  .filter((file) => file.endsWith('.json'))
  .sort()
  .map((file) => ({
    name: `validate/${file}`,
    data: JSON.parse(readFileSync(new URL(file, dir), 'utf8')) as ValidateFixture,
  }));

beforeAll(async () => {
  await loadCore(readFileSync(fileURLToPath(new URL('./pkg/chorus_wasm_bg.wasm', import.meta.url))));
});

describe('validate_op conformance through the actual wasm bridge (fixtures/validate)', () => {
  for (const { name, data } of fixtures) {
    it(name, () => {
      expect(data.fn).toBe('validate_op');
      const raw = typeof data.args[0] === 'string' ? data.args[0] : JSON.stringify(data.args[0]);
      if (typeof data.expect === 'object' && data.expect.error) {
        if (data.expect.message) {
          expect(() => validateOp(raw)).toThrow(data.expect.message);
        } else {
          expect(() => validateOp(raw)).toThrow();
        }
      } else {
        expect(validateOp(raw)).toBe(data.expect);
      }
    });
  }
});
