'use strict';
// Run via the CLI's browser_first_run test against its disposable loopback server.
const { chromium } = require('playwright');
const assert = require('node:assert/strict');
const [url, server] = require('node:fs').readFileSync(0, 'utf8').trim().split('\n');

(async () => {
  const browser = await chromium.launch();
  try {
    const page = await browser.newPage({viewport: {width: 820, height: 780}});
    page.setDefaultTimeout(8000);
    await page.goto(url);
    assert.equal(new URL(page.url()).hash, '');
    assert.equal(await page.locator('input').count(), 3);
    if (process.env.SB_SETUP_PREVIEW) {
      await page.screenshot({path: process.env.SB_SETUP_PREVIEW});
    }
    await page.setViewportSize({width: 390, height: 780});
    assert.ok(await page.evaluate(() => document.body.scrollWidth <= window.innerWidth));
    const password = page.getByLabel('密码');
    assert.equal(await password.getAttribute('type'), 'password');
    await page.getByLabel('接口地址').fill(server);
    await page.getByLabel('账号').fill('fixture-user');
    await password.fill('wrong-password');
    const submit = page.getByRole('button', { name: '登录并保存' });
    await submit.click();
    await page.getByText('登录失败', {exact: false}).waitFor();
    assert.equal(await password.inputValue(), '');
    await password.fill('fixture-password');
    await submit.click();
    await page.getByText('已登录 StarBridge').waitFor();
    assert.equal(await page.locator('form').isVisible(), false);
    assert.equal(await password.inputValue(), '');
  } finally {
    await browser.close();
  }
})();
