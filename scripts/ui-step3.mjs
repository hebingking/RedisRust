import { chromium } from 'playwright-core';
const browser = await chromium.connectOverCDP('http://127.0.0.1:9333');
const context = browser.contexts()[0];
const page = context.pages().find((p) => p.url().includes('tauri.localhost')) || context.pages()[0];
const errors = [];
page.on('console', (m) => { if (m.type() === 'error') { errors.push(m.text()); console.log('[console.error]', m.text()); } });
page.on('pageerror', (e) => { errors.push(e.message); console.log('[pageerror]', e.message); });
const shot = (name) => page.screenshot({ path: `D:/pojo/redisRust/delivery/screenshots/${name}.png` });

// 重新加载，保证设置页干净且处于浅色默认 1024x648
await page.setViewportSize({ width: 1024, height: 648 }).catch(() => {});
await page.reload();
await page.waitForTimeout(1200);
// 连接（如有需要）并打开 DB0 后进入内存分析
if (await page.locator('button.conn-act[title="连接"]').count()) {
  await page.locator('button.conn-act[title="连接"]').first().click();
  await page.waitForTimeout(1400);
}
await page.locator('.topbar button', { hasText: '内存分析' }).click();
await page.waitForTimeout(1000);
const gate = page.locator('button', { hasText: '连接并加载 DB 列表' });
if (await gate.count()) { await gate.click(); await page.waitForTimeout(1200); }

// 重置选项存储，确保初始选择来自已发现 DB（DB0、DB2）
await page.evaluate(() => localStorage.removeItem('redisrust-analysis-options'));
await page.reload();
await page.waitForTimeout(1300);
if (await page.locator('button.conn-act[title="连接"]').count()) {
  await page.locator('button.conn-act[title="连接"]').first().click();
  await page.waitForTimeout(1400);
}
await page.locator('.db-row', { hasText: 'DB0' }).first().click();
await page.waitForTimeout(800);
await page.locator('.topbar button', { hasText: '内存分析' }).click();
await page.waitForTimeout(1000);
// 只选 DB2 做“运行中”截图；确保 DB5 未选
for (const db of ['DB0', 'DB5']) {
  const chip = page.locator('.db-chip').filter({ hasText: new RegExp(`^✓?\\s*${db}\\b`) });
  const cls = await chip.first().getAttribute('class');
  if (cls && cls.includes('on')) await chip.first().click();
}
await page.locator('.opt select').nth(0).selectOption('full');
const nums = page.locator('.opt input[type="number"]');
await nums.nth(0).fill('200');
await page.locator('.opt input[placeholder="* 或 user:*"]').fill('*');
console.log('CHIPS BEFORE RUN:', (await page.locator('.db-chips').innerText()).replace(/\n/g, ' '));
await page.locator('button', { hasText: '开始分析' }).click();
await page.waitForTimeout(3400);
console.log('RUNNING STATE:', (await page.locator('.panel').nth(1).innerText()).slice(0, 650));
await shot('06-scan-running');
const cancelBtn = page.locator('button', { hasText: '取消' });
if (await cancelBtn.count()) { await cancelBtn.first().click(); await page.waitForTimeout(900); }

// 选择 DB0、DB2、DB5 高速完整跑一遍
for (const db of ['DB0', 'DB5']) {
  const chip = page.locator('.db-chip').filter({ hasText: new RegExp(`^✓?\\s*${db}\\b`) });
  const cls = await chip.first().getAttribute('class');
  if (!cls || !cls.includes('on')) await chip.first().click();
}
await nums.nth(0).fill('2000');
await page.locator('button', { hasText: '开始分析' }).click();
let done = false;
const t0 = Date.now();
while (Date.now() - t0 < 30000) {
  await page.waitForTimeout(500);
  const res = page.locator('section.panel.results');
  if (await res.count()) { const txt = await res.innerText(); if (txt.includes('导出 CSV')) { done = true; break; } }
}
await page.waitForTimeout(1000);
console.log('DONE?', done, 'BODY TAIL:', (await page.locator('body').innerText()).slice(-800));
// 滚动到结果区，同时加高视口以同时看到前缀树、Top 表与完整明细
await page.setViewportSize({ width: 1024, height: 1180 }).catch(() => {});
await page.waitForTimeout(400);
const results = page.locator('section.panel.results');
if (await results.count()) await results.evaluate((el) => el.scrollIntoView({ block: 'start' }));
await page.waitForTimeout(600);
await shot('07-full-analysis');
console.log('ERRORS:', errors.length, JSON.stringify(errors.slice(0, 6)));
await browser.close();
