// Real-browser UI test for the simplified Team page (团队大纲 + 智能体库).
//
// Boots an isolated harness server (throwaway PARABLE_HOME) and a headless Edge
// instance, opens the Team page, and drives the outline view via real DOM
// interactions through the Chrome DevTools Protocol.
//
// Usage: node tests/mindmap-ui.mjs [port] [token]

import { spawn } from 'node:child_process';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { fileURLToPath } from 'node:url';

const HERE = path.dirname(fileURLToPath(import.meta.url));
const REPO = path.resolve(HERE, '..');
const PORT = Number(process.argv[2] || 8977);
const TOKEN = process.argv[3] || 'uitoken';
const CDP_PORT = PORT + 1000;
const EDGE = 'C:\\Program Files (x86)\\Microsoft\\Edge\\Application\\msedge.exe';
const BIN = process.env.PARABLE_BIN || path.join(REPO, 'target', 'debug', 'parable.exe');
const SHOT = path.join(HERE, 'screenshots', 'team-outline.png');
fs.mkdirSync(path.dirname(SHOT), { recursive: true });

const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
let pass = 0, fail = 0;
function check(name, cond, extra = '') {
  if (cond) { pass++; console.log('  PASS  ' + name); }
  else { fail++; console.log('  FAIL  ' + name + (extra ? '  ' + extra : '')); }
}

async function waitFor(fn, ms = 15000, every = 150) {
  const deadline = Date.now() + ms;
  let last;
  while (Date.now() < deadline) {
    try { const v = await fn(); if (v) return v; } catch (e) { last = e; }
    await sleep(every);
  }
  if (last) console.error('waitFor last error:', last.message);
  return null;
}

const H = { 'X-Parable-Token': TOKEN, 'Content-Type': 'application/json' };
async function api(p, opts = {}) {
  const res = await fetch(`http://127.0.0.1:${PORT}/api${p}`, {
    method: opts.method || 'GET',
    headers: H,
    body: opts.body ? JSON.stringify(opts.body) : undefined,
  });
  const text = await res.text();
  let data = null;
  try { data = text ? JSON.parse(text) : null; } catch { data = { raw: text }; }
  return { status: res.status, data, raw: text };
}

class CDP {
  constructor(wsUrl) {
    this.ws = new WebSocket(wsUrl);
    this.nextId = 1;
    this.pending = new Map();
    this.errors = [];
    this.ready = new Promise((resolve, reject) => {
      this.ws.addEventListener('open', () => resolve());
      this.ws.addEventListener('error', (e) => reject(new Error('ws error: ' + (e.message || 'unknown'))));
    });
    this.ws.addEventListener('message', (ev) => {
      let msg;
      try { msg = JSON.parse(ev.data); } catch { return; }
      if (msg.id && this.pending.has(msg.id)) {
        const p = this.pending.get(msg.id);
        this.pending.delete(msg.id);
        if (msg.error) p.reject(new Error(msg.error.message || JSON.stringify(msg.error)));
        else p.resolve(msg.result);
        return;
      }
      if (msg.method === 'Runtime.exceptionThrown') {
        const d = msg.params.exceptionDetails || {};
        this.errors.push('exception: ' + (d.exception && d.exception.description || d.text));
      } else if (msg.method === 'Runtime.consoleAPICalled' && (msg.params.type === 'error' || msg.params.type === 'assert')) {
        const text = (msg.params.args || []).map((a) => a.value !== undefined ? String(a.value) : (a.description || a.type)).join(' ');
        this.errors.push('console.' + msg.params.type + ': ' + text);
      } else if (msg.method === 'Log.entryAdded' && msg.params.entry && msg.params.entry.level === 'error') {
        this.errors.push('log: ' + msg.params.entry.text + (msg.params.entry.url ? ' @ ' + msg.params.entry.url : ''));
      }
    });
  }
  send(method, params = {}) {
    const id = this.nextId++;
    return new Promise((resolve, reject) => {
      this.pending.set(id, { resolve, reject });
      this.ws.send(JSON.stringify({ id, method, params }));
    });
  }
  async eval(expression, awaitPromise = true) {
    const r = await this.send('Runtime.evaluate', {
      expression, awaitPromise, returnByValue: true, userGesture: true,
    });
    if (r.exceptionDetails) {
      const d = r.exceptionDetails;
      throw new Error('eval failed: ' + (d.exception && d.exception.description || d.text));
    }
    return r.result ? r.result.value : undefined;
  }
  async screenshot(file) {
    const r = await this.send('Page.captureScreenshot', { format: 'png', captureBeyondViewport: false });
    fs.mkdirSync(path.dirname(file), { recursive: true });
    fs.writeFileSync(file, Buffer.from(r.data, 'base64'));
  }
  close() { try { this.ws.close(); } catch {} }
}

let srvProc = null, edgeProc = null, cdp = null;
let edgeDir = null;

async function main() {
  if (!fs.existsSync(BIN)) throw new Error('parable binary not found: ' + BIN);
  if (!fs.existsSync(EDGE)) throw new Error('Edge not found: ' + EDGE);
  const HOME = fs.mkdtempSync(path.join(os.tmpdir(), 'parable-mm-ui-'));
  edgeDir = path.join(HOME, 'edge-profile');
  fs.writeFileSync(path.join(HOME, 'config.toml'), 'name = "mm-ui"\nlang = "zh"\npermission_mode = "full"\n');

  srvProc = spawn(BIN, ['--port', String(PORT), '--token', TOKEN, '--workspace', HOME], {
    cwd: REPO,
    env: { ...process.env, PARABLE_HOME: HOME, RUST_LOG: 'warn' },
    stdio: ['ignore', 'pipe', 'pipe'],
  });
  srvProc.stderr.on('data', (d) => process.stderr.write('[srv!] ' + d));
  const up = await waitFor(async () => (await api('/health')).status === 200, 20000);
  if (!up) throw new Error('server did not become healthy');
  console.log('server up on ' + PORT + ', home ' + HOME);

  const ns = await api('/session/new', { method: 'POST', body: { title: 'UI 验证会话' } });
  const sid = ns.data && ns.data.session && ns.data.session.id;
  check('session created for UI', !!sid, JSON.stringify(ns.data));
  if (!sid) throw new Error('no session');

  edgeProc = spawn(EDGE, [
    '--headless=new', '--disable-gpu', '--no-first-run', '--no-default-browser-check',
    '--hide-scrollbars', '--remote-debugging-port=' + CDP_PORT,
    '--user-data-dir=' + edgeDir, '--window-size=1500,950', 'about:blank',
  ], { stdio: ['ignore', 'ignore', 'ignore'] });

  const version = await waitFor(async () => {
    const r = await fetch(`http://127.0.0.1:${CDP_PORT}/json/version`);
    return r.ok ? r.json() : null;
  }, 20000);
  if (!version) throw new Error('Edge CDP did not start');

  const target = await (await fetch(
    `http://127.0.0.1:${CDP_PORT}/json/new?` + encodeURIComponent(`http://127.0.0.1:${PORT}/?token=${TOKEN}`),
    { method: 'PUT' }
  )).json();
  cdp = new CDP(target.webSocketDebuggerUrl);
  await cdp.ready;
  await cdp.send('Runtime.enable');
  await cdp.send('Page.enable');
  await cdp.send('Log.enable');
  await cdp.send('Emulation.setDeviceMetricsOverride', { width: 1500, height: 950, deviceScaleFactor: 1, mobile: false });

  const booted = await waitFor(async () => await cdp.eval(
    `document.readyState === 'complete' && typeof go === 'function' && typeof api === 'function'`
  ), 30000);
  check('index.html booted', !!booted);
  if (!booted) throw new Error('page did not boot');

  const hydrated = await waitFor(async () => await cdp.eval(
    `typeof S === 'object' && S !== null && typeof conv !== 'undefined'`
  ), 15000);
  check('app state hydrated', !!hydrated);
  const opened = await cdp.eval(`(async () => {
    try { conv = { id: ${JSON.stringify(sid)} }; await go('team'); return 'ok'; }
    catch (e) { return 'ERR:' + e.message; }
  })()`);
  check('navigated to team page', opened === 'ok', String(opened));

  // --- 1. simplified layout: only outline + agents, default outline --------
  console.log('\n[UI 1] simplified team page default');
  const ready = await waitFor(async () => await cdp.eval(
    `!!(document.querySelector('#tm-outline-root .mm-outline-row') && document.querySelector('#tm-outline-root .mm-outline-page__bar select[data-act="map-select"]'))`
  ), 20000);
  await sleep(500);
  const s1 = await cdp.eval(`(() => {
    const root = document.querySelector('#tm-outline-root');
    const rows = [...document.querySelectorAll('#tm-outline-root .mm-outline-row')].map(r => ({ text: r.textContent.trim().slice(0, 60), selected: r.classList.contains('is-selected') }));
    const rr = root ? root.getBoundingClientRect() : null;
    const page = document.querySelector('#tm-outline-root .mm-outline-page');
    const pr = page ? page.getBoundingClientRect() : null;
    return {
      tabs: [...document.querySelectorAll('.tm-tab')].map(b => ({ id: b.dataset.tmtab, on: b.classList.contains('on'), text: b.textContent.trim() })),
      outlines: document.querySelectorAll('#tm-outline-root .mm-outline-row').length,
      rows,
      hasCanvas: !!document.querySelector('#tm-outline-root .mm-canvas, #mm-root .mm-canvas, .mm-node'),
      outlineVisible: !document.querySelector('#tm-pane-outline').hidden,
      agentsHidden: document.querySelector('#tm-pane-agents').hidden,
      barButtons: [...document.querySelectorAll('#tm-outline-root .mm-outline-page__bar .mm-tbtn')].map(b => b.dataset.act),
      mapSelect: (document.querySelector('#tm-outline-root .mm-outline-page__bar select[data-act="map-select"]') || {}).value || null,
      map: MM.app.getMap ? MM.app.getMap() : null,
      rootRect: rr && { w: Math.round(rr.width), h: Math.round(rr.height) },
      pageRect: pr && { x: Math.round(pr.x), w: Math.round(pr.width), h: Math.round(pr.height) },
      mmMounted: !!(MM.app && MM.app.isMounted && MM.app.isMounted()),
    };
  })()`);
  console.log('  state:', JSON.stringify({ ...s1, map: undefined }));
  check('MM.app is mounted', s1.mmMounted === true);
  check('team page has exactly two tabs: outline + agents', s1.tabs.length === 2 && s1.tabs[0].id === 'outline' && s1.tabs[1].id === 'agents', JSON.stringify(s1.tabs));
  check('outline is the default active tab', s1.tabs[0].on === true && s1.outlineVisible === true && s1.agentsHidden === true);
  check('no graphical canvas/node rendered', s1.hasCanvas === false);
  check('default outline map auto-created with root row', s1.map && s1.map.nodes && s1.map.nodes.length >= 1 && s1.outlines >= 1, 'nodes=' + (s1.map && s1.map.nodes.length));
  check('outline pane fills team page width', s1.pageRect && s1.pageRect.w >= 800 && s1.pageRect.h >= 380, JSON.stringify(s1.pageRect));
  check('outline toolbar has map selector + node actions', s1.mapSelect === s1.map.id && ['add-child', 'add-sibling', 'delete-selection', 'undo', 'redo', 'new-map', 'rename-map'].every(a => s1.barButtons.includes(a)), JSON.stringify(s1.barButtons));
  await cdp.screenshot(SHOT);
  if (!s1.map) return;

  // --- 2. add child via toolbar -> inline rename -> persisted ---------------
  console.log('\n[UI 2] add child + inline rename');
  const before = s1.map.nodes.length;
  await cdp.eval(`document.querySelector('#tm-outline-root .mm-tbtn[data-act="add-child"]').click()`);
  const grew = await waitFor(async () => await cdp.eval(
    `!!(MM.app.getMap() && MM.app.getMap().nodes.length === ${before + 1} && document.querySelectorAll('#tm-outline-root .mm-outline-row').length === ${before + 1} && document.querySelector('#tm-outline-root .mm-outline-input'))`
  ), 8000);
  check('toolbar add-child creates a node and opens inline editor', !!grew);
  const edited = await cdp.eval(`(() => {
    const ed = document.querySelector('#tm-outline-root .mm-outline-input');
    if (!ed) return 'no-editor';
    ed.focus();
    ed.value = 'UI 大纲子节点';
    ed.dispatchEvent(new Event('input', { bubbles: true }));
    ed.dispatchEvent(new KeyboardEvent('keydown', { key: 'Enter', bubbles: true, cancelable: true }));
    return 'ok';
  })()`);
  check('outline inline editor commits on Enter', edited === 'ok', String(edited));
  const childSaved = await waitFor(async () => {
    const r = await api('/mindmaps?session=' + encodeURIComponent(sid));
    const m = r.data && r.data.map;
    return m && m.nodes.length === before + 1 && m.nodes.some(n => n.text === 'UI 大纲子节点') ? m : null;
  }, 8000);
  check('new child text persisted on server', !!childSaved);
  await sleep(250);
  const selectedChild = await cdp.eval(`(() => { const r = document.querySelector('#tm-outline-root .mm-outline-row.is-selected'); return r ? r.textContent.trim() : null; })()`);
  check('new node is selected and highlighted', selectedChild && selectedChild.includes('UI 大纲子节点'), String(selectedChild));
  await cdp.screenshot(SHOT.replace(/\.png$/, '-child.png'));

  // --- 3. add sibling + delete + undo/redo ----------------------------------
  console.log('\n[UI 3] add sibling, delete, undo/redo');
  await cdp.eval(`document.querySelector('#tm-outline-root .mm-tbtn[data-act="add-sibling"]').click()`);
  const sib = await waitFor(async () => await cdp.eval(
    `!!(MM.app.getMap().nodes.length === ${before + 2} && document.querySelector('#tm-outline-root .mm-outline-input'))`
  ), 8000);
  check('add-sibling creates a sibling node', !!sib);
  await cdp.eval(`(() => {
    const ed = document.querySelector('#tm-outline-root .mm-outline-input');
    ed.focus(); ed.value = '待删除的同级节点';
    ed.dispatchEvent(new Event('input', { bubbles: true }));
    ed.dispatchEvent(new KeyboardEvent('keydown', { key: 'Enter', bubbles: true, cancelable: true }));
  })()`);
  const sibSaved = await waitFor(async () => {
    const r = await api('/mindmaps?session=' + encodeURIComponent(sid));
    return r.data && r.data.map && r.data.map.nodes.length === before + 2 && r.data.map.nodes.some(n => n.text === '待删除的同级节点');
  }, 8000);
  check('sibling node persisted on server', !!sibSaved);

  await cdp.eval(`document.querySelector('#tm-outline-root .mm-tbtn[data-act="delete-selection"]').click()`);
  await sleep(400); // 危险操作确认键 300ms 武装期
  const confirmOpen = await cdp.eval(`!!document.querySelector('#cfm.open')`);
  check('delete asks for confirmation', confirmOpen);
  if (confirmOpen) await cdp.eval(`document.querySelector('#cfm [data-cf="1"]').click()`);
  const deleted = await waitFor(async () => await cdp.eval(
    `!!(MM.app.getMap().nodes.length === ${before + 1} && ![...document.querySelectorAll('#tm-outline-root .mm-outline-row')].some(r => r.textContent.includes('待删除的同级节点')))`
  ), 8000);
  check('delete removes the selected sibling', !!deleted);
  await cdp.eval(`document.querySelector('#tm-outline-root .mm-tbtn[data-act="undo"]').click()`);
  const undone = await waitFor(async () => await cdp.eval(
    `!!(MM.app.getMap().nodes.length === ${before + 2} && [...document.querySelectorAll('#tm-outline-root .mm-outline-row')].some(r => r.textContent.includes('待删除的同级节点')))`
  ), 8000);
  check('undo restores the deleted node', !!undone);
  await cdp.eval(`document.querySelector('#tm-outline-root .mm-tbtn[data-act="redo"]').click()`);
  const redone = await waitFor(async () => await cdp.eval(
    `!!(MM.app.getMap().nodes.length === ${before + 1} && ![...document.querySelectorAll('#tm-outline-root .mm-outline-row')].some(r => r.textContent.includes('待删除的同级节点')))`
  ), 8000);
  check('redo re-applies the delete', !!redone);

  // --- 4. tabs: agents tab works, switching back keeps outline mounted -----
  console.log('\n[UI 4] switch to agent library and back');
  await cdp.eval(`document.querySelector('.tm-tab[data-tmtab="agents"]').click()`);
  await sleep(350);
  const agents = await cdp.eval(`(() => ({
    outlineHidden: document.querySelector('#tm-pane-outline').hidden,
    agentsHidden: document.querySelector('#tm-pane-agents').hidden,
    hasAdd: !!document.querySelector('#ag-add'),
    hasList: !!document.querySelector('#ag-list'),
    mounted: MM.app.isMounted(),
  }))()`);
  check('agent library tab shows its pane', agents.agentsHidden === false && agents.outlineHidden === true && agents.hasAdd && agents.hasList, JSON.stringify(agents));
  await cdp.eval(`document.querySelector('.tm-tab[data-tmtab="outline"]').click()`);
  await sleep(500);
  const back = await cdp.eval(`(() => ({
    rows: document.querySelectorAll('#tm-outline-root .mm-outline-row').length,
    outlineHidden: document.querySelector('#tm-pane-outline').hidden,
    mounted: MM.app.isMounted(),
    hasCanvas: !!document.querySelector('#tm-outline-root .mm-canvas'),
  }))()`);
  check('switching back restores outline without canvas', back.outlineHidden === false && back.mounted && !back.hasCanvas && back.rows === before + 1, JSON.stringify(back));
  await cdp.screenshot(SHOT);

  // --- 5. console errors ----------------------------------------------------
  console.log('\n[UI 5] console/runtime errors');
  const realErrors = cdp.errors.filter(e => !/favicon|Failed to load resource: the server responded with a status of 404 \(Not Found\)/i.test(e));
  console.log('  captured errors:', JSON.stringify(cdp.errors, null, 2));
  check('no JS runtime/console errors during UI flow', realErrors.length === 0, realErrors.join(' | ').slice(0, 500));

  console.log(`\nUI-PASS=${pass}  UI-FAIL=${fail}`);
  if (fail > 0) process.exitCode = 1;
}

try {
  await main();
} catch (e) {
  console.error('FATAL:', e && e.stack || e);
  process.exitCode = 1;
} finally {
  try { if (cdp) cdp.close(); } catch {}
  try { if (edgeProc) edgeProc.kill(); } catch {}
  try { if (srvProc) srvProc.kill(); } catch {}
  await sleep(300);
  try { if (edgeDir) fs.rmSync(path.dirname(edgeDir), { recursive: true, force: true }); } catch {}
}