import { existsSync } from 'node:fs';
import { fileURLToPath } from 'node:url';
import { chromium, type Browser } from '@playwright/test';
import { rolldown } from 'rolldown';
import { transformSync } from 'rolldown/utils';
import { compile, compileModule } from 'svelte/compiler';

export const WEB_ROOT = fileURLToPath(new URL('../../../', import.meta.url)).replaceAll('\\', '/').replace(/\/$/, '');
export const SVELTE_SRC = `${WEB_ROOT}/node_modules/svelte/src`;
const CHROME_PATH = 'C:/Program Files/Google/Chrome/Application/chrome.exe';

export function resolveSvelte(source: string): string | undefined {
  if (source === 'svelte') return `${SVELTE_SRC}/index-client.js`;
  if (source === 'svelte/reactivity') return `${SVELTE_SRC}/reactivity/index-client.js`;
  if (source.startsWith('svelte/internal/')) {
    const rest = source.slice('svelte/internal/'.length);
    return `${SVELTE_SRC}/internal/${rest}${source === 'svelte/internal/client' ? '/index.js' : '.js'}`;
  }
  return undefined;
}

export interface BundleMountedOptions {
  name: string;
  resolveId: (source: string, importer: string | undefined) => string | undefined | void;
  load: (id: string) => string | undefined | void;
  onLog?: boolean;
}

export async function bundleMounted(options: BundleMountedOptions): Promise<string> {
  const bundle = await rolldown({
    input: 'test:entry',
    platform: 'browser',
    resolve: { conditionNames: ['browser', 'import', 'default'] },
    ...(options.onLog === false ? { onLog: () => {} } : {}),
    plugins: [{
      name: options.name,
      resolveId(source, importer) {
        return options.resolveId(source, importer) ?? resolveSvelte(source);
      },
      load(id) {
        return options.load(id);
      },
      transform(code, id) {
        if (id.endsWith('.svelte.ts')) return compileModule(transformSync(id, code).code, { filename: id, generate: 'client' }).js.code;
        if (id.endsWith('.svelte.js')) return compileModule(code, { filename: id.replace(/^test:/, ''), generate: 'client' }).js.code;
        if (id.endsWith('.svelte')) return compile(code, { filename: id.replace(/^test:/, ''), generate: 'client', css: 'injected' }).js.code;
      },
    }],
  });
  try {
    return (await bundle.generate({ format: 'iife' })).output[0].code;
  } finally {
    await bundle.close();
  }
}

export function launchChrome(): Promise<Browser> {
  return chromium.launch({ headless: true, ...(existsSync(CHROME_PATH) ? { executablePath: CHROME_PATH } : {}) });
}
