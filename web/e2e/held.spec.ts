// Held changes (IDENTITY §8.5, D-554 to D-558) with real devices and a real server: a browser that was offline
// switches to someone who became two meanwhile. Both devices ask who it was, by the keyboard alone; what is answered
// on one goes away on the other; nothing answered offline or during `held pause` is lost.
import { execFileSync } from 'node:child_process';
import { type BrowserContext, type Page, expect, test } from '@playwright/test';
import { addMember, enrol, fronting, go, invite, live, switchIn } from './helpers';

const [bin, ...rest] = (process.env.CHORUS_E2E_CLI ?? '').trim().split(/\s+/);
const server = (...args: string[]) => execFileSync(bin, [...rest, ...args], { encoding: 'utf8' });

test.describe.configure({ mode: 'serial' });
test.use({ serviceWorkers: 'allow' });

// this suite's own list: its devices lose their connection on purpose, and the other suites' "no console errors"
// shouldn't see that
const problems: string[] = [];
function watch(page: Page, who: string): Page {
  page.on('console', (m) => {
    if (m.type() === 'error' && !m.text().includes('ERR_INTERNET_DISCONNECTED')) problems.push(`${who}: console: ${m.text()}`);
  });
  page.on('pageerror', (e) => problems.push(`${who}: pageerror: ${e.message}`));
  page.on('response', (r) => { if (r.status() >= 400) problems.push(`${who}: ${r.status()} ${new URL(r.url()).pathname}`); });
  return page;
}

let phone: Page;
let laptop: Page;
let away: BrowserContext;

test.beforeAll(async ({ browser }) => {
  phone = watch(await (await browser.newContext()).newPage(), 'held phone');
  away = await browser.newContext();
  laptop = watch(await away.newPage(), 'held laptop');
});
test.afterAll(async () => {
  server('held', 'resume');
  await phone?.context().close();
  await away?.close();
});

/** A route by its hash alone: works offline. */
const route = (page: Page, hash: string) => page.evaluate((h) => { location.hash = h; }, `#/${hash}`);
/** Tab until `what` has the focus, then press `key`: a hand on the keyboard only. */
async function by(page: Page, name: string | RegExp, key = 'Enter'): Promise<void> {
  // in the sheet, while one is open: what is behind it can't be reached
  const within = (await page.getByRole('dialog').count()) ? page.getByRole('dialog').last() : page;
  const what = within.getByRole('button', { name, exact: typeof name === 'string', disabled: false }).first();
  await expect(what).toBeVisible();
  for (let i = 0; i < 80; i++) {
    if (await what.evaluate((e) => e === document.activeElement)) { await page.keyboard.press(key); return; }
    await page.keyboard.press('Tab');
  }
  throw new Error(`the keyboard never reached ${name}`);
}
/** The focus is on the page's own content, not lost to the document. */
const focusKept = (page: Page) => expect.poll(() => page.evaluate(() => document.activeElement?.closest('.held, [role=dialog], main') !== null)).toBe(true);
const held = (page: Page) => page.getByRole('region', { name: 'Waiting for you' });
const cards = (page: Page) => held(page).locator('article');

async function offlineSwitch(name: string): Promise<void> {
  await route(laptop, 'members');
  await laptop.getByRole('link', { name, exact: true }).click();
  await laptop.getByRole('button', { name: 'Switch in' }).click();
  await expect(fronting(laptop)).toContainText(name);
}

test('an old device switches to someone who became two: both devices ask who it was', async () => {
  await enrol(phone, invite('system'), 'Held check');
  for (const n of ['Zed', 'Kit', 'Zia', 'Moss']) await addMember(phone, n);
  await switchIn(phone, 'Kit');
  await go(phone, 'settings/devices');
  await phone.getByRole('button', { name: 'Link another device…' }).click();
  const link = await phone.locator('section[aria-label="Link another device"] code').innerText();
  await enrol(laptop, link.match(/\/i\/([A-Za-z0-9_-]+)/)![1]);
  await go(laptop, 'members');
  await expect(laptop.getByRole('link', { name: 'Zed', exact: true })).toBeVisible();
  await laptop.evaluate(() => navigator.serviceWorker.ready.then(() => undefined));
  await away.setOffline(true);

  await go(phone, 'members/remap');
  await phone.getByRole('button', { name: 'New remap' }).first().click();
  const sheet = phone.getByRole('dialog', { name: 'New remap' });
  const next = (name: string) => sheet.getByRole('button', { name, exact: true }).click();
  await sheet.getByRole('radio', { name: /^Some members/ }).click();
  await next('Next');
  if (await sheet.getByRole('button', { name: 'Add a change' }).isVisible()) await next('Add a change');
  await sheet.getByRole('checkbox', { name: /^Zed/ }).click();
  await next('Next');
  await sheet.getByRole('radio', { name: /^Replaced by someone new/ }).click();
  await next('Next');
  for (const n of [/^Zia/, /^Moss/]) await sheet.getByRole('checkbox', { name: n }).click();
  await next('Done');
  await next('Next');
  await next('Preview');
  await next('Next');
  await next('Continue without');
  await next('Record remap');
  await expect(sheet).toHaveCount(0);

  for (const n of ['Zed', 'Kit', 'Zed', 'Kit', 'Zed', 'Kit', 'Zed']) await offlineSwitch(n);
  await away.setOffline(false);
  await live(laptop);
  for (const p of [laptop, phone]) {
    await go(p, 'history?waiting=1');
    await expect(cards(p)).toHaveCount(4);
  }
  // nobody is shown as fronting who doesn't exist any more, on the device that didn't do it
  await go(phone, 'fronting');
  await expect(fronting(phone)).not.toContainText('Zed');
  await go(phone, 'history?waiting=1');
});

test('answered by the keyboard, on one device: gone on the other, and the focus is never lost', async ({}, info) => {
  await phone.screenshot({ path: info.outputPath('waiting-phone.png'), fullPage: true });
  await by(phone, /^Place this change, /);
  await focusKept(phone);
  await phone.keyboard.press('Escape');
  await focusKept(phone);
  await expect(cards(phone)).toHaveCount(4);
  await by(phone, /^Place this change, /);
  const sheet = phone.getByRole('dialog', { name: 'Place this change' });
  await phone.screenshot({ path: info.outputPath('place-phone.png') });
  await expect(sheet.getByRole('checkbox', { name: /^Zia/ })).toBeVisible();
  if (!(await sheet.getByRole('checkbox', { name: /^Zia/ }).isChecked())) {
    await sheet.getByRole('checkbox', { name: /^Zia/ }).focus();
    await phone.keyboard.press('Space');
  }
  await by(phone, 'Place this change');
  await expect(sheet).toHaveCount(0);
  await expect(cards(phone)).toHaveCount(3);
  await expect(cards(laptop)).toHaveCount(3);
  await focusKept(phone);

  // set aside, found in Trash on the other device, put back there
  await by(phone, /^Set aside, /);
  await expect(cards(phone)).toHaveCount(2);
  await expect(cards(laptop)).toHaveCount(2);
  await focusKept(phone);
  await go(laptop, 'trash');
  const aside = laptop.getByRole('region', { name: 'Set-aside changes' });
  await expect(aside.locator('article')).toHaveCount(1);
  await by(laptop, /^Restore, /);
  await expect(aside.locator('article')).toHaveCount(0);
  await focusKept(laptop);
  await go(laptop, 'history?waiting=1');
  await expect(cards(laptop)).toHaveCount(3);
  await expect(cards(phone)).toHaveCount(3);
});

test('two tabs: either answers, and the one that is left goes on', async () => {
  const second = watch(await phone.context().newPage(), 'held phone tab 2');
  await second.goto('/#/history?waiting=1');
  await expect(cards(second)).toHaveCount(3);
  await by(second, /^Set aside, /);
  for (const p of [second, phone, laptop]) await expect(cards(p)).toHaveCount(2);
  // the tab that syncs closes: the other takes over
  await phone.close();
  phone = second;
  await live(phone);
  await expect(cards(phone)).toHaveCount(2);
});

test('paused, offline and reloaded: the answer is kept, and goes through after the pause', async () => {
  server('held', 'pause');
  await phone.reload();
  await live(phone);
  await by(phone, /^Set aside, /);
  await expect(cards(phone)).toHaveCount(1);
  // the server's answer to that choice is what tells a device (D-557)
  await expect(held(phone)).toContainText('Held changes are paused on your server.');
  await expect(cards(laptop)).toHaveCount(2);
  // the app closed and opened without a connection
  await phone.context().setOffline(true);
  await phone.reload();
  await expect(cards(phone)).toHaveCount(1);
  await phone.context().setOffline(false);
  await live(phone);
  await phone.waitForTimeout(3_000);
  await expect(cards(laptop)).toHaveCount(2);
  server('held', 'resume');
  await expect(cards(laptop)).toHaveCount(1, { timeout: 100_000 });
});

test('deleted for good: gone from both devices, also after a reload', async ({}, info) => {
  await by(phone, /^More, /);
  await phone.screenshot({ path: info.outputPath('more-phone.png') });
  await by(phone, 'Delete forever');
  await phone.screenshot({ path: info.outputPath('erase-phone.png') });
  await by(phone, 'Delete forever');
  for (const p of [phone, laptop]) await expect(cards(p)).toHaveCount(0, { timeout: 30_000 });
  for (const p of [phone, laptop]) {
    await p.reload();
    await live(p);
    await go(p, 'history?waiting=1');
    await expect(held(p)).toContainText('Nothing waiting for you.');
  }
});

test('no errors but the lost connection', () => {
  expect(problems).toEqual([]);
});
