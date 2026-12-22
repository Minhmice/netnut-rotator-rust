import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { createRequire } from 'node:module';
import test from 'node:test';

const { chromium } = createRequire(new URL('../../proxy-checker/package.json', import.meta.url))('playwright');
const asset = name => readFileSync(new URL(`../src/panel/${name}`, import.meta.url), 'utf8');
const html = `<!doctype html><style>${asset('style.css')}</style>${asset('filters.svg')}
  <div id="unit"><div class="shell"><section class="app"></section></div></div>
  <script>window.sent = []; window.ipc = { postMessage: message => sent.push(message) };</script>
  <script>${['views.js', 'motion.js', 'controller.js'].map(asset).join('\n')}</script>`;
const config = { enabled: true, auto: true, min_slots: 3, max_slots: 8, target: 4,
  rpm_per_slot: 10, interval: 180, standby_interval: 1800, autostart: false };
const snapshot = { connected: true, observed: true, reason: '', tokens: 1000, rpm: 4,
  activity: { samples: [], changes: [] }, accounts: [{ id: 1, active: true, percent: 90 }], config };

test('desktop panel', { timeout: 15000 }, async t => {
  const browser = await chromium.launch({ timeout: 5000 });
  t.after(() => browser.close());
  let page;
  const push = (data = snapshot) => page.evaluate(s => receive(s, false, true), data);
  t.beforeEach(async () => {
    page = await browser.newPage({ offline: true, reducedMotion: 'reduce', viewport: { width: 408, height: 610 } });
    page.setDefaultTimeout(2000);
    await page.setContent(html);
    await push();
  });
  t.afterEach(() => page.close());
  await t.test('priority, quota forecast, timeline and notification choices', async () => {
    await push({...snapshot, mask:15, scale:'Queue rising', accounts:[{...snapshot.accounts[0], eta:Math.floor(Date.now()/1000)+5400, rank:1}],timeline:[[Math.floor(Date.now()/1000),'Enabled',1,'Manual']]});
    assert.match(await page.locator('.surface').last().innerText(), /1h 30m/);
    await page.click('nav [data-go=page1]');
    await page.click('.roster summary');
    const priority=page.locator('[name="priority:1"]');
    assert.equal(await priority.inputValue(),'1');
    await priority.selectOption('-1');
    assert.equal(await page.evaluate(()=>sent.at(-1)),'priority:1:-1');
    await page.click('nav [data-go=page2]');
    assert.match(await page.locator('.events').innerText(),/Manual/);
    assert.match(await page.locator('.surface').innerText(),/Queue rising/);
    await page.click('.chrome [data-go=settings]');
    await page.click('[name="alert:2"]');
    assert.equal(await page.evaluate(()=>sent.at(-1)),'alert:2:0');
  });

  await t.test('account switch requests explicit state and waits for router confirmation', async () => {
    await page.click('nav [data-go="page1"]');
    const toggle = page.getByRole('switch');
    await toggle.click();
    assert.equal(await page.evaluate(() => sent.at(-1)), 'off:1');
    assert.equal(await toggle.getAttribute('aria-checked'), 'true');
    assert.ok(await toggle.isDisabled());
    await push({ ...snapshot, accounts: [{ id: 1, active: false, blocked: true, percent: 90 }] });
    await page.click('[data-go="group2"]');
    await toggle.click();
    assert.equal(await page.evaluate(() => sent.at(-1)), 'on:1');
  });

  await t.test('refresh keeps the exact control, not another shortcut to the same page', async () => {
    for (const selector of ['nav [data-go=page1]', 'nav [data-go=page2]', '.bottom [data-go=settings]']) {
      await page.focus(selector);
      await push();
      assert.equal(await page.locator(`${selector}:focus`).count(), 1, selector);
    }
  });

  await t.test('focus returns to the current group when its focused account leaves', async () => {
    await page.click('nav [data-go=page1]');
    await page.click('summary');
    await push();
    assert.equal(await page.locator('details[open] summary:focus').count(), 1);
    await push({ ...snapshot, accounts: [{ id: 1, active: false, ready: true, percent: 90 }] });
    assert.equal(await page.locator('[data-go=group0]:focus').count(), 1);
  });

  await t.test('non-preset values remain visible until a new setting is acknowledged', async () => {
    await page.click('.chrome [data-go=settings]');
    await push({ ...snapshot, config: { ...config, rpm_per_slot: 17, interval: 45, standby_interval: 7200 } });
    const values = () => page.locator('select').evaluateAll(nodes => nodes.map(n => n.value));
    assert.deepEqual(await values(), ['1', '3', '8', '17', '45', '7200']);
    await page.selectOption('[name=interval]', '180');
    assert.equal(await page.evaluate(() => sent.at(-1)), 'interval:180');
    assert.equal(await page.inputValue('[name=interval]'), '45');
    await push();
    assert.equal(await page.inputValue('[name=interval]'), '180');
  });

  await t.test('drag excludes controls and pin survives refresh and pocket mode', async () => {
    const pin = page.getByRole('button', { name: 'Always on top' });
    await page.locator('.brand').click({ button: 'right' });
    await page.locator('.brand').click();
    await pin.click();
    assert.deepEqual(await page.evaluate(() => sent), ['ready', 'drag', 'pin']);
    await page.evaluate(() => setPinned(true));
    await push();
    await page.click('[data-go=compact]');
    await page.setViewportSize({ width: 328, height: 300 });
    assert.equal(await pin.getAttribute('aria-pressed'), 'true');
    assert.ok(await page.locator('.chrome').evaluate(el => el.scrollWidth <= el.clientWidth));
    await pin.press('Enter');
    assert.equal(await page.evaluate(() => sent.at(-1)), 'pin');
    await page.evaluate(() => setPinned(false));
    assert.equal(await pin.getAttribute('aria-pressed'), 'false');
  });

  await t.test('reduced motion cancels the range highlight without masking 1h', async () => {
    await page.click('nav [data-go=page2]');
    await page.emulateMedia({ reducedMotion: 'no-preference' });
    await page.waitForFunction(() => !matchMedia('(prefers-reduced-motion: reduce)').matches);
    await page.click('[data-go=range1]');
    await page.locator('.views > i').evaluate(el => el.getAnimations()[0].pause());
    await page.emulateMedia({ reducedMotion: 'reduce' });
    await page.locator('.views > i').waitFor({ state: 'detached' });
    assert.equal(await page.getAttribute('[data-go=range1]', 'aria-pressed'), 'true');
  });
});
