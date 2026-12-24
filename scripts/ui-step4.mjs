import { chromium } from 'playwright-core';
const browser = await chromium.connectOverCDP('http://127.0.0.1:9333');
const context = browser.contexts()[0];
const page = context.pages().find((p) => p.url().includes('tauri.localhost')) || context.pages()[0];
const errors = [];
page.on('console', (m) => { if (m.type() === 'error') { errors.push(m.text()); console.log('[console.error]', m.text()); } });
page.on('pageerror', (e) => { errors.push(e.message); console.log('[pageerror]', e.message); });
const shot = (name) => page.screenshot({ path: `D:/pojo/redisRust/delivery/screenshots/${name}.png` });

// 终端
await page.locator('.topbar button', { hasText: '命令终端' }).click();
await page.waitForTimeout(900);
console.log('TERMINAL:', (await page.locator('body').innerText()).slice(-700));
const termInput = page.locator('.console-page .input-row input');
if (await termInput.count()) {
  await termInput.fill('DBSIZE');
  await termInput.press('Enter');
  await page.waitForTimeout(500);
  await termInput.fill('GET app:name');
  await termInput.press('Enter');
  await page.waitForTimeout(500);
  console.log('TERM OUTPUT:', (await page.locator('.console-page .output').innerText()).slice(0, 500));
  await shot('08-console.png');
}

// 慢日志
await page.locator('.topbar button', { hasText: '慢日志' }).click();
await page.waitForTimeout(1000);
console.log('SLOWLOG:', (await page.locator('.slow-page').innerText()).slice(0, 700));
await shot('09-slowlog.png');
const chk = page.locator('.slow-page input[type="checkbox"]');
if (await chk.count()) {
  await chk.first().check();
  await page.waitForTimeout(900);
  console.log('SLOWLOG ARGS:', (await page.locator('.slow-page').innerText()).slice(0, 700));
}

// 队列
await page.locator('.topbar button', { hasText: '队列' }).click();
await page.waitForTimeout(1200);
console.log('QUEUES:', (await page.locator('.q-page').innerText()).slice(0, 600));

// 深色 + 窄窗口
const themeBtn = page.locator('.topbar button[title="切换到深色"]');
if (await themeBtn.count()) { await themeBtn.click(); await page.waitForTimeout(500); }
// 回到 DB0 或内存分析展示深色布局
await page.locator('.tabs button, .workspace-tabs button').filter({ hasText: '演示实例 Redis 8.12.2 · DB0' }).first().click().catch(async () => {
  await page.locator('.db-row', { hasText: 'DB0' }).first().click().catch(() => {});
});
await page.waitForTimeout(900);
try { await page.setViewportSize({ width: 900, height: 600 }); } catch (e) { console.log('resize err', e.message); }
await page.waitForTimeout(500);
console.log('VIEWPORT:', await page.evaluate(() => ({ w: innerWidth, h: innerHeight, theme: document.documentElement.getAttribute('data-theme') })));
await shot('10-dark-narrow.png');
console.log('ERRORS:', errors.length, JSON.stringify(errors.slice(0, 6)));
await browser.close();
