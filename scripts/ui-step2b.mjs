import { chromium } from 'playwright-core';
const browser = await chromium.connectOverCDP('http://127.0.0.1:9333');
const context = browser.contexts()[0];
const page = context.pages().find((p) => p.url().includes('tauri.localhost')) || context.pages()[0];
const errors = [];
page.on('console', (m) => { if (m.type() === 'error') { errors.push(m.text()); console.log('[console.error]', m.text()); } });
page.on('pageerror', (e) => { errors.push(e.message); console.log('[pageerror]', e.message); });
const shot = (name) => page.screenshot({ path: `D:/pojo/redisRust/delivery/screenshots/${name}.png` });

// 确保处于平铺视图后再选择 user:hash:42
if ((await page.locator('.key-table').count()) === 0) {
  await page.locator('button[title="切换树形 / 平铺"]').first().click();
  await page.waitForTimeout(600);
}
await page.locator('.key-table tbody tr', { hasText: 'user:hash:42' }).first().click();
await page.waitForTimeout(700);
await page.locator('.mode-seg button', { hasText: 'JSON' }).click();
await page.locator('.detail-pane input').first().fill('"id":7');
await page.locator('button', { hasText: '搜索内容' }).click();
await page.waitForTimeout(1300);
console.log('JSON RESULT:', (await page.locator('.detail-pane').innerText()).slice(-700));
await shot('04-json-search-hit');

await page.locator('.mode-seg button', { hasText: '正则' }).click();
await page.locator('.detail-pane input').first().fill('[');
await page.locator('button', { hasText: '搜索内容' }).click();
await page.waitForTimeout(700);
console.log('REGEX ERR:', (await page.locator('.detail-pane').innerText()).slice(-300));
await shot('05-regex-error');
console.log('ERRORS:', errors.length, JSON.stringify(errors.slice(0, 5)));
await browser.close();
