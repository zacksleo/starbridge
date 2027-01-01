(() => {
  'use strict';
  function el(tag, text, cls) {
    const node = document.createElement(tag);
    if (text !== undefined) node.textContent = text;
    if (cls) node.className = cls;
    return node;
  }

  function button(label, fn) {
    const b = el('button', label, 'btn btn-sm');
    b.type = 'button';
    b.onclick = fn;
    return b;
  }

  window.StarBridgeWorkspace = (peer, invoke, t) => {
    const dialog = el('dialog', undefined, 'workspace files');
    const header = el('header');
    const status = el('span', '', 'status');
    status.role = 'status';
    header.append(el('strong', 'SFTP' + ' · ' + peer), status,
      button(t('关闭'), () => dialog.close()));
    dialog.append(header);
    document.body.append(dialog);
    dialog.addEventListener('close', () => dialog.remove());
    dialog.showModal();
    openFiles(dialog, peer, invoke, t, status);
  };

  function openFiles(dialog, peer, invoke, t, status) {
    const body = el('section', undefined, 'panes');
    dialog.append(body);
    const local = el('article');
    const remote = el('article');
    body.append(local, remote);
    const left = el('div', undefined, 'file-list');
    const right = el('div', undefined, 'file-list');
    const location = el('input', undefined, 'inline-input');
    location.setAttribute('aria-label', t('远端目录'));
    location.value = '.';
    let path = '.';
    const call = (op, name = '', dir = path) => invoke('sftp', {peer, op, path: dir, name});
    const sorted = items => items.sort((a, b) => Number(!!b.dir) - Number(!!a.dir) || a.name.localeCompare(b.name));
    const refreshLocal = async () => show(left, await call('local'), false);
    const load = async dir => {
      const result = await call('list', '', dir);
      location.value = path = result.path;
      show(right, result.items, true);
    };
    async function run(fn) {
      if (body.inert) return;
      body.inert = true;
      status.textContent = t('操作中…');
      try {
        const message = await fn();
        status.textContent = message || '';
      } catch (err) {
        status.textContent = err.message;
      } finally {
        body.inert = false;
      }
    }
    function show(container, items, isRemote) {
      container.replaceChildren();
      if (!items.length) container.append(el('p', t('空目录')));
      for (const item of sorted(items)) {
        const row = el('div', undefined, 'file-row');
        const name = el('span', item.name + (item.dir ? '/' : ''));
        name.title = item.name;
        row.append(name);
        if (item.dir) {
          row.append(button(t('打开'), () => run(() => load(path.replace(/\/$/, '') + '/' + item.name))));
        } else {
          row.append(el('small', item.size.toLocaleString() + ' B'));
          if (!isRemote) {
            const remove = button('×', () => {
              if (remove.textContent === '×') {
                remove.textContent = t('确认移除');
                setTimeout(() => { remove.textContent = '×'; }, 3500);
              } else {
                run(async () => { await call('remove_local', item.name); await refreshLocal(); });
              }
            });
            remove.title = t('移除传输区副本');
            remove.setAttribute('aria-label', remove.title);
            row.append(remove, button(t('另存为'), () => run(async () => { await call('export', item.name); })));
          }
          row.append(button(t(isRemote ? '下载' : '上传'), () => run(async () => {
            const n = await call(isRemote ? 'download' : 'upload', item.name);
            if (isRemote) await refreshLocal();
            else await load(path);
            return t('传输完成') + ' · ' + n.toLocaleString() + ' B';
          })));
        }
        container.append(row);
      }
    }
    const a = el('nav');
    a.append(el('strong', t('传输区')), button(t('选择文件'), () => run(async () => {
      await call('import');
      await refreshLocal();
    })));
    const b = el('nav');
    const go = () => run(() => load(location.value || '.'));
    location.onkeydown = event => { if (event.key === 'Enter') go(); };
    b.append(button(t('上一级'), () => run(() => load(path + '/..'))), location, button(t('前往'), go));
    local.append(a, left);
    remote.append(b, right);
    dialog.append(el('footer', t('选择本机文件再上传，下载后可另存到本机。')));
    run(async () => { await refreshLocal(); await load('.'); });
  }
})();
