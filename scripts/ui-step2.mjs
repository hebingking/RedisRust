import { chromium } from 'playwright-core';

const browser = await chromium.connectOverCDP('http://127.0.0.1:9333');
const context = browser.contexts()[0];
const page = context.pages().find((p) => p.url().includes('tauri.localhost')) || context.pages()[0];
const errors = [];
page.on('console', (m) => { if (m.type() === 'error') { errors.push(m.text()); console.log('[console.error]', m.text()); } });
page.on('pageerror', (e) => { errors.push(e.message); console.log('[pageerror]', e.message); });

const shot = (name) => page.screenshot({ path: `D:/pojo/redisRust/delivery/screenshots/${name}.png` });

// 切平铺
await page.locator('button[title="切换树形 / 平铺"]').click();
await page.waitForTimeout(500);
console.log('FLAT rows:', await page.locator('.key-table tbody tr').count());

// 选中 user:profile:42
await page.locator('.key-table tbody tr', { hasText: 'user:profile:42' }).first().click();
await page.waitForTimeout(900);
console.log('DETAIL PANE:', (await page.locator('.detail-pane').innerText()).slice(0, 700));
await shot('03-key-detail');

// 选中 hash 并做 JSON 搜索
await page.locator('.key-table tbody tr', { hasText: 'user:hash:42' }).first().click();
await page.waitForTimeout(800);
console.log('HASH PANE:', (await page.locator('.detail-pane').innerText()).slice(0, 500));
// 选 JSON 模式
await page.locator('.mode-seg button', { hasText: 'JSON' }).click();
await page.locator('.detail-pane input').first().fill('status id 7');
await page.locator('button', { hasText: '搜索内容' }).click();
await page.waitForTimeout(1500);
console.log('AFTER JSON SEARCH:', (await page.locator('.detail-pane').innerText()).slice(0, 1200));
await shot('04-json-search-hit');

// 非法正则
await page.locator('.mode-seg button', { hasText: '正则' }).click();
await page.locator('.detail-pane input').first().fill('[');
await page.locator('button', { hasText: '搜索内容' }).click();
await page.waitForTimeout(700);
console.log('REGEX ERROR PANE:', (await page.locator('.detail-pane').innerText()).slice(0, 600));
await shot('05-regex-error');
console.log('ERRORS:', errors.length, JSON.stringify(errors.slice(0, 5)));
await browser.close();
