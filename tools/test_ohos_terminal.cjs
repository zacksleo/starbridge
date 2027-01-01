'use strict';

// Run after ohos/frontend/prepare.cjs. Emulate only the ArkTS port, not xterm.
const { chromium } = require('playwright');
const assert = require('node:assert/strict');
const { pathToFileURL } = require('node:url');
const path = require('node:path');

(async () => {
  const browser = await chromium.launch();
  try {
    const context = await browser.newContext({ viewport: { width: 940, height: 560 }, locale: 'en-US' });
    await context.addInitScript(() => {
      window.requests = [];
      let greeted = false;
      window.starbridge = {
        post(id, op, data, cols, rows) {
          window.requests.push({ op, data, cols, rows });
          if (op !== 'read') {
            queueMicrotask(() => window.terminalReply(id, null, ''));
          } else if (!greeted) {
            greeted = true;
            const greeting = [...new TextEncoder().encode('SSH session ready\r\n$ ')];
            queueMicrotask(() => window.terminalReply(id, greeting, ''));
          }
        },
      };
    });
    const url = pathToFileURL(path.join(__dirname,
      '../ohos/hap/entry/src/main/resources/rawfile/terminal/terminal.html')).href;
    const errors = [];
    const a = await context.newPage();
    const b = await context.newPage();
    for (const page of [a, b]) {
      page.on('pageerror', error => errors.push(error.message));
      await page.goto(url);
      await page.waitForFunction(() => document.querySelector('#status')?.textContent === 'Connected');
    }
    const input = page => page.evaluate(() =>
      window.requests.filter(r => r.op === 'write').map(r => r.data).join(''));
    await a.keyboard.type('first');
    await b.keyboard.type('second');
    await b.setViewportSize({ width: 530, height: 450 });
    await b.waitForFunction(() => {
      const sizes = window.requests.filter(r => r.op === 'resize');
      return sizes.length > 1 && sizes.at(-1).cols < sizes[0].cols && sizes.at(-1).rows < sizes[0].rows;
    });
    assert.equal(await input(a), 'first');
    assert.equal(await input(b), 'second');
    await a.close();
    await b.keyboard.type('ok');
    assert.equal(await input(b), 'secondok');
    assert.deepEqual(errors, []);
    console.log('Independent terminal input, resize and close passed');
  } finally {
    await browser.close();
  }
})();
