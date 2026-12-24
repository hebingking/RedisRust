import { chromium } from 'playwright-core';

const browser = await chromium.connectOverCDP('http://127.0.0.1:9333');
const context = browser.contexts()[0];
const page = context.pages().find((p) => p.url().includes('tauri.localhost')) || context.pages()[0];
const errors = [];
page.on('console', (m) => { if (m.type() === 'error') { errors.push(m.text()); console.log('[console.error]', m.text()); } });
page.on('pageerror', (e) => { errors.push(e.message); console.log('[pageerror]', e.message); });

await page.evaluate(() => {
  localStorage.clear();
  const conn = {
    id: 'demo',
    name: '演示实例 Redis 8.12.2',
    url: 'redis://127.0.0.1:6399',
    db: 0,
    group: '本地测试',
    envTag: 'test',
    readOnly: false,
    dbAliases: { '0': '业务库', '2': '同名对比', '5': '空库' }
  };
  localStorage.setItem('redisrust-connections', JSON.stringify([conn]));
});
await page.reload();
await page.waitForTimeout(1200);
await page.screenshot({ path: 'D:/pojo/redisRust/delivery/screenshots/01-home.png' });
console.log('HOME BODY:', (await page.locator('body').innerText()).slice(0, 600));

// 连接
await page.locator('button.conn-act[title="连接"]').first().click();
await page.waitForTimeout(1800);
console.log('AFTER CONNECT:', (await page.locator('.tree').innerText()).slice(0, 500));

// 打开 DB0
await page.locator('.db-row', { hasText: 'DB0' }).first().click();
await page.waitForTimeout(1800);
console.log('DB0 BODY:', (await page.locator('body').innerText()).slice(0, 1500));
await page.screenshot({ path: 'D:/pojo/redisRust/delivery/screenshots/02-db-workspace.png' });
console.log('ERRORS:', errors.length, JSON.stringify(errors.slice(0, 5)));
await browser.close();
