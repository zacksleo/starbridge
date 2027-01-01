(() => {
  'use strict';
  const host = document.querySelector('main');
  const state = document.querySelector('#status');
  const english = /^en/i.test(navigator.language);
  const term = new Terminal({
    cursorBlink: true, scrollback: 5000, fontSize: 14, lineHeight: 1.14,
    fontFamily: 'Menlo, Consolas, monospace', theme: {background: '#101720', foreground: '#e3ecf6'}
  });
  const fit = new FitAddon.FitAddon();
  term.loadAddon(fit);
  term.open(host);
  const pending = new Map();
  let sequence = 0;
  let active = true;
  let input = Promise.resolve();
  window.terminalReply = (id, result, error) => {
    const request = pending.get(id);
    if (!request) return;
    pending.delete(id);
    if (error) request.reject(new Error(error));
    else request.resolve(result);
  };
  function send(op, data = '') {
    return new Promise((resolve, reject) => {
      const id = ++sequence;
      pending.set(id, {resolve, reject});
      window.starbridge.post(id, op, data, term.cols, term.rows);
    });
  }
  function fail(err) {
    state.textContent = err.message;
    active = false;
  }
  function queue(op, data) {
    input = input.then(() => active && send(op, data)).catch(fail);
  }
  function resize() {
    document.querySelector('#size').textContent = term.cols + ' × ' + term.rows;
    queue('resize');
  }
  term.onData(data => {
    while (data.length) {
      let n = Math.min(data.length, 8192);
      if (n < data.length && /[\uD800-\uDBFF]/.test(data[n-1])) n--;
      queue('write', data.slice(0, n));
      data = data.slice(n);
    }
  });
  fit.fit();
  resize();
  term.onResize(resize);
  new ResizeObserver(() => fit.fit()).observe(host);
  term.focus();
  state.textContent = english ? 'Connecting…' : '正在连接…';
  async function read() {
    while (active) {
      const data = await send('read');
      if (data === null) {
        state.textContent = english ? 'Session ended' : '会话已结束';
        active = false;
        break;
      }
      if (!data.length) continue;
      state.textContent = english ? 'Connected' : '已连接';
      await new Promise(done => term.write(new Uint8Array(data), done));
    }
  }
  read().catch(fail);
})();
