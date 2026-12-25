// Real-browser smoke test for the Team Mindmap UI.
//
// Boots an isolated harness server (throwaway PARABLE_HOME) and a headless Edge
// instance, opens the Team page, and drives the mindmap through real DOM
// interactions via the Chrome DevTools Protocol. Captures screenshots into
// tests/screenshots/ for visual review.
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
const SHOTS = path.join(HERE, 'screenshots');
fs.mkdirSync(SHOTS, { recursive: true });

const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
let pass = 0, fail = 0;
function check(name, cond, extra = '') {
  if (cond) { pass++; console.log('  PASS  ' + name); }
  else { fail++; console.log('  FAIL  ' + name + (extra ? '  ' + extra : '')); }
}

const nodesInside = (nodes, rect) => nodes.length > 0 && nodes.every(n => n.w > 0 && n.x >= rect.x - 2 && n.y >= rect.y - 2 && n.x + n.w <= rect.x + rect.w + 2 && n.y + n.h <= rect.y + rect.h + 2);

async function waitFor(fn, ms = 20000, every = 200) {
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
    this.events = [];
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
      this.events.push(msg);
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
  async screenshot(name) {
    const r = await this.send('Page.captureScreenshot', { format: 'png', captureBeyondViewport: false });
    const file = path.join(SHOTS, name);
    fs.writeFileSync(file, Buffer.from(r.data, 'base64'));
    console.log('  shot  ' + file);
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
    env: { ...process.env, PARABLE_HOME: HOME, RUST_LOG: 'warn' },
    stdio: ['ignore', 'pipe', 'pipe'],
  });
  srvProc.stderr.on('data', (d) => process.stderr.write('[srv!] ' + d));
  const up = await waitFor(async () => (await api('/health')).status === 200, 20000);
  if (!up) throw new Error('server did not become healthy');
  console.log('server up on ' + PORT + ', home ' + HOME);

  // Fresh conversation so the Team page has a session to bind to.
  const ns = await api('/session/new', { method: 'POST', body: { title: 'UI 验证会话' } });
  let sid = ns.data && ns.data.session && ns.data.session.id;
  if (!sid) {
    const chat = await api('/chat', { method: 'POST', body: { text: 'hello' } });
    sid = chat.data && chat.data.sessionId;
  }
  check('session created for UI', !!sid, JSON.stringify(ns.data));
  if (!sid) throw new Error('no session');

  edgeProc = spawn(EDGE, [
    '--headless=new',
    '--disable-gpu',
    '--no-first-run',
    '--no-default-browser-check',
    '--hide-scrollbars',
    '--remote-debugging-port=' + CDP_PORT,
    '--user-data-dir=' + edgeDir,
    '--window-size=1500,950',
    'about:blank',
  ], { stdio: ['ignore', 'ignore', 'ignore'] });

  const version = await waitFor(async () => {
    const r = await fetch(`http://127.0.0.1:${CDP_PORT}/json/version`);
    return r.ok ? r.json() : null;
  }, 20000);
  if (!version) throw new Error('Edge CDP did not start');
  console.log('Edge CDP ready: ' + (version.Browser || ''));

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

  // Wait for the app shell to finish its initial boot.
  const booted = await waitFor(async () => await cdp.eval(
    `document.readyState === 'complete' && typeof go === 'function' && typeof api === 'function'`
  ), 30000);
  check('index.html booted', !!booted);
  if (!booted) throw new Error('page did not boot');

  // Wait for settings/session hydration; then bind conv to our fresh session
  // and navigate to the Team page (in-app navigation, same as clicking the nav).
  const hydrated = await waitFor(async () => await cdp.eval(
    `typeof S === 'object' && S !== null && typeof conv !== 'undefined'`
  ), 15000);
  check('app state hydrated', !!hydrated);
  const opened = await cdp.eval(`(async () => {
    try { conv = { id: ${JSON.stringify(sid)} }; } catch (e) { return 'ERR:' + e.message; }
    await go('team');
    return 'ok';
  })()`);
  check('navigated to team page', opened === 'ok', String(opened));

  // --- 1. default mindmap tab mounts and renders --------------------------
  console.log('\n[UI 1] team page default tab');
  const mounted = await waitFor(async () => await cdp.eval(
    `!!(document.querySelector('#mm-root .mm-canvas') && document.querySelectorAll('#mm-root .mm-node').length > 0)`
  ), 20000);
  await sleep(700);
  const s1 = await cdp.eval(`(() => {
    const root = document.querySelector('#mm-root');
    const tabs = [...document.querySelectorAll('.tm-tab')].map(b => ({ id: b.dataset.tmtab, on: b.classList.contains('on'), text: b.textContent.trim() }));
    const canvas = document.querySelector('#mm-root .mm-canvas');
    const host = document.querySelector('#mm-root .mm-canvas-host');
    const rr = root ? root.getBoundingClientRect() : null;
    const cr = canvas ? canvas.getBoundingClientRect() : null;
    const hr = host ? host.getBoundingClientRect() : null;
    const nodes = [...document.querySelectorAll('#mm-root .mm-node')].map(n => ({ text: (n.querySelector('.mm-node__text') || n).textContent.trim().slice(0, 40), r: (() => { const b = n.getBoundingClientRect(); return { x: Math.round(b.x), y: Math.round(b.y), w: Math.round(b.width), h: Math.round(b.height) }; })() }));
    return {
      mmMounted: !!(window.MM && MM.app && MM.app.isMounted && MM.app.isMounted()),
      hasMap: !!(MM.app && MM.app.getMap && MM.app.getMap()),
      mapTitle: MM.app && MM.app.getMap ? (MM.app.getMap() || {}).title : null,
      mapNodes: MM.app && MM.app.getMap ? ((MM.app.getMap() || {}).nodes || []).length : -1,
      tabs, rootRect: rr && { x: Math.round(rr.x), y: Math.round(rr.y), w: Math.round(rr.width), h: Math.round(rr.height) },
      canvasRect: cr && { x: Math.round(cr.x), y: Math.round(cr.y), w: Math.round(cr.width), h: Math.round(cr.height) },
      hostRect: hr && { x: Math.round(hr.x), y: Math.round(hr.y), w: Math.round(hr.width), h: Math.round(hr.height) },
      nodeEls: nodes,
      toolbarBtns: document.querySelectorAll('#mm-root .mm-tbtn').length,
      sideTabs: [...document.querySelectorAll('#mm-root .mm-tab')].map(b => b.dataset.tab),
      saveState: (document.querySelector('#mm-root .mm-save-state') || {}).textContent || '',
      rootHtml: root ? root.outerHTML.slice(0, 900) : null,
      rootClass: root ? root.className : null,
      shells: document.querySelectorAll('#mm-root .mm-shell, #mm-root .mm-empty, #mm-root .mm-canvas').length,
      mmKeys: window.MM ? Object.keys(window.MM) : null,
      convId: (typeof conv !== 'undefined' && conv) ? conv.id : null,
      worldTransform: (document.querySelector('#mm-root .mm-world') || {}).style ? document.querySelector('#mm-root .mm-world').style.transform : null,
      nodeStyles: [...document.querySelectorAll('#mm-root .mm-node')].map(n => n.style.cssText),
      edgeDebug: (() => { const layer = document.querySelector('#mm-root .mm-edge-layer'); if (!layer) return null; const lr = layer.getBoundingClientRect(); return { cls: layer.getAttribute('class'), w: layer.getAttribute('width'), h: layer.getAttribute('height'), rect: { x: Math.round(lr.x), y: Math.round(lr.y), w: Math.round(lr.width), h: Math.round(lr.height) }, paths: [...layer.querySelectorAll('path')].slice(0, 6).map(p => ({ cls: p.getAttribute('class'), d: (p.getAttribute('d') || '').slice(0, 70), stroke: getComputedStyle(p).stroke, sw: getComputedStyle(p).strokeWidth, op: getComputedStyle(p).opacity })) }; })(),
      geom: (() => {
        const R = (sel) => { const e = document.querySelector(sel); if (!e) return null; const b = e.getBoundingClientRect(); return { x: Math.round(b.x), y: Math.round(b.y), r: Math.round(b.right), b: Math.round(b.bottom), w: Math.round(b.width), h: Math.round(b.height) }; };
        const mainR = R('#mm-root .mm-main');
        const tb = document.querySelector('#mm-root .mm-toolbar');
        const tbOverflow = tb ? [...tb.querySelectorAll('*')].filter(e => { const b = e.getBoundingClientRect(); return mainR && b.width > 0 && (b.right > mainR.r + 1 || b.left < mainR.x - 1); }).slice(0, 8).map(e => ({ tag: e.tagName, cls: e.className && e.className.baseVal !== undefined ? e.className.baseVal : e.className, act: e.dataset ? e.dataset.act : '', x: Math.round(e.getBoundingClientRect().x), r: Math.round(e.getBoundingClientRect().right), y: Math.round(e.getBoundingClientRect().y) })) : [];
        const inspHead = R('#mm-root .mm-insp-head');
        const inspTitle = R('#mm-root .mm-insp-head-title');
        return { main: mainR, rail: R('#mm-root .mm-rail'), side: R('#mm-root .mm-side'), toolbar: R('#mm-root .mm-toolbar'), canvas: R('#mm-root .mm-canvas'), inspHead, inspTitle, tbOverflow, elbow: document.elementFromPoint((inspHead ? inspHead.x + inspHead.w / 2 : 1100), (inspHead ? inspHead.y + inspHead.h / 2 : 290)) ? (() => { const e = document.elementFromPoint((inspHead ? inspHead.x + inspHead.w / 2 : 1100), (inspHead ? inspHead.y + inspHead.h / 2 : 290)); return e.tagName + '.' + (e.className.baseVal !== undefined ? e.className.baseVal : e.className); })() : null };
      })(),
    };
  })()`);
  console.log('  state:', JSON.stringify(s1));
  check('MM.app is mounted', s1.mmMounted === true);
  check('mindmap is the default team tab', s1.tabs.length >= 3 && s1.tabs[0].on === true && s1.tabs[0].id === 'mindmap', JSON.stringify(s1.tabs));
  check('default map auto-created', s1.hasMap && s1.mapNodes >= 1, 'nodes=' + s1.mapNodes);
  check('canvas element rendered with non-zero size', s1.canvasRect && s1.canvasRect.w > 300 && s1.canvasRect.h > 200, JSON.stringify(s1.canvasRect));
  check('canvas host fills stage (>= 380x300)', s1.hostRect && s1.hostRect.w >= 380 && s1.hostRect.h >= 300, JSON.stringify(s1.hostRect));
  check('root node element rendered', s1.nodeEls.length >= 1 && s1.nodeEls.some(n => n.r.w > 20 && n.r.h > 10), JSON.stringify(s1.nodeEls));
  check('all nodes are inside the canvas viewport', s1.nodeEls.every(n => n.r.x >= s1.canvasRect.x - 2 && n.r.y >= s1.canvasRect.y - 2 && n.r.x + n.r.w <= s1.canvasRect.x + s1.canvasRect.w + 2 && n.r.y + n.r.h <= s1.canvasRect.y + s1.canvasRect.h + 2), JSON.stringify({ c: s1.canvasRect, n: s1.nodeEls }));
  check('toolbar rendered', s1.toolbarBtns >= 10, 'btns=' + s1.toolbarBtns);
  check('side tabs are props/outline/ai', JSON.stringify(s1.sideTabs) === JSON.stringify(['props', 'outline', 'ai']), JSON.stringify(s1.sideTabs));
  console.log('  early console errors:', JSON.stringify(cdp.errors));
  await cdp.screenshot('mindmap-01-default.png');
  if (!s1.hasMap) { console.log('  rootHtml:', s1.rootHtml); return; }

  // --- 2. add child via toolbar -> canvas node + server persistence -------
  console.log('\n[UI 2] add child node through toolbar');
  const before = s1.mapNodes;
  await cdp.eval(`document.querySelector('#mm-root .mm-tbtn[data-act="add-child"]').click()`);
  const grew = await waitFor(async () => await cdp.eval(
    `!!(MM.app.getMap() && MM.app.getMap().nodes.length === ${before + 1} && document.querySelectorAll('#mm-root .mm-node').length === ${before + 1})`
  ), 8000);
  check('toolbar add-child creates node in canvas', !!grew);
  const persisted = await waitFor(async () => {
    const r = await api('/mindmaps?session=' + encodeURIComponent(sid));
    const m = r.data && r.data.map;
    return m && m.nodes.length === before + 1 ? m : null;
  }, 8000);
  check('new node persisted on server', !!persisted && persisted.revision >= 2, persisted ? 'rev=' + persisted.revision + ' nodes=' + persisted.nodes.length : 'not persisted');
  await sleep(300);
  const edgeDbg = await cdp.eval(`(() => { const layer = document.querySelector('#mm-root .mm-edge-layer'); if (!layer) return null; const lr = layer.getBoundingClientRect(); return { cls: layer.getAttribute('class'), wAttr: layer.getAttribute('width'), hAttr: layer.getAttribute('height'), rect: { x: Math.round(lr.x), y: Math.round(lr.y), w: Math.round(lr.width), h: Math.round(lr.height) }, paths: [...layer.querySelectorAll('path')].slice(0, 8).map(p => ({ cls: p.getAttribute('class'), d: (p.getAttribute('d') || '').slice(0, 90), stroke: getComputedStyle(p).stroke, sw: getComputedStyle(p).strokeWidth, op: getComputedStyle(p).opacity, disp: getComputedStyle(p).display })) }; })()`);
  console.log('  edge:', JSON.stringify(edgeDbg));
  await cdp.screenshot('mindmap-02-added-child.png');

  // --- 3. inline edit on the new node (double click -> editor -> Enter) ---
  console.log('\n[UI 3] inline edit node text');
  const edited = await cdp.eval(`(() => {
    const nodes = [...document.querySelectorAll('#mm-root .mm-node')];
    const target = nodes.find(n => !n.classList.contains('mm-node--root')) || nodes[nodes.length - 1];
    if (!target) return 'no-node';
    target.dispatchEvent(new MouseEvent('dblclick', { bubbles: true, cancelable: true, view: window }));
    const ed = document.querySelector('#mm-root .mm-node-editor');
    if (!ed) return 'no-editor';
    ed.focus();
    ed.value = 'UI 实机编辑';
    ed.dispatchEvent(new Event('input', { bubbles: true }));
    ed.dispatchEvent(new KeyboardEvent('keydown', { key: 'Enter', bubbles: true, cancelable: true }));
    return 'ok';
  })()`);
  check('dblclick opens inline editor and commits on Enter', edited === 'ok', String(edited));
  const textSaved = await waitFor(async () => {
    const r = await api('/mindmaps?session=' + encodeURIComponent(sid));
    const m = r.data && r.data.map;
    return m && m.nodes.some(n => n.text === 'UI 实机编辑') ? m : null;
  }, 8000);
  check('edited text persisted on server', !!textSaved);
  if (!edited || edited === 'ok') {
    const shown = await waitFor(async () => await cdp.eval(
      `[...document.querySelectorAll('#mm-root .mm-node-text')].some(e => e.textContent.includes('UI 实机编辑')) && !document.querySelector('#mm-root .mm-node-editor')`
    ), 5000);
    check('edited text shown in canvas and editor closed', !!shown);
  }
  await sleep(300);
  await cdp.screenshot('mindmap-03-edited.png');

  // --- 4. side tabs: props -> outline -> ai --------------------------------
  console.log('\n[UI 4] side tabs');
  await cdp.eval(`document.querySelector('#mm-root .mm-tab[data-tab="props"]').click()`);
  await sleep(300);
  const props = await cdp.eval(`(() => {
    const p = document.querySelector('#mm-root .mm-side__panel--props');
    return { hidden: p.hidden, text: p.textContent.slice(0, 120), sections: p.querySelectorAll('.mm-insp-sec').length, html: p.innerHTML.length };
  })()`);
  check('props tab visible with inspector content', props.hidden === false && props.sections >= 1 && props.html > 200, JSON.stringify(props));
  await cdp.screenshot('mindmap-04-props.png');

  await cdp.eval(`document.querySelector('#mm-root .mm-tab[data-tab="outline"]').click()`);
  await sleep(400);
  const outline = await cdp.eval(`(() => {
    const p = document.querySelector('#mm-root .mm-side__panel--outline');
    return { hidden: p.hidden, rows: p.querySelectorAll('.mm-outline-row, .mm-outline__item, [data-nodeid]').length, text: p.textContent.slice(0, 120) };
  })()`);
  check('outline tab shows tree rows', outline.hidden === false && outline.rows >= 1, JSON.stringify(outline));
  await cdp.screenshot('mindmap-05-outline.png');

  await cdp.eval(`document.querySelector('#mm-root .mm-tab[data-tab="ai"]').click()`);
  await sleep(400);
  const ai = await cdp.eval(`(() => {
    const p = document.querySelector('#mm-root .mm-side__panel--ai');
    return { hidden: p.hidden, chips: p.querySelectorAll('.mm-ai__chip').length, text: p.textContent.slice(0, 120), html: p.innerHTML.length };
  })()`);
  check('AI tab shows quick actions', ai.hidden === false && ai.chips >= 5, JSON.stringify(ai));
  await cdp.screenshot('mindmap-06-ai.png');

  // --- 5. templates modal / new map ----------------------------------------
  console.log('\n[UI 5] create map from template modal');
  await cdp.eval(`document.querySelector('#mm-root .mm-rail [data-rail-new]').click()`);
  await sleep(400);
  const modal = await cdp.eval(`(() => {
    const wrap = document.querySelector('.mm-modal-wrap');
    const tpls = [...document.querySelectorAll('.mm-modal-wrap .mm-templates .mm-tpl')];
    return { count: tpls.length, labels: tpls.map(t => t.textContent.trim().slice(0, 24)), modal: !!wrap, inBody: wrap ? wrap.parentNode === document.body : false };
  })()`);
  check('template modal lists templates', modal.count >= 4, JSON.stringify(modal));
  await cdp.screenshot('mindmap-07-templates.png');
  if (modal.count >= 2) {
    await cdp.eval(`document.querySelectorAll('.mm-modal-wrap .mm-templates .mm-tpl')[1].click()`);
    await sleep(300);
    const confirm = await cdp.eval(`(() => { const b = [...document.querySelectorAll('.mm-modal-wrap .mm-modal__row button')].find(x => /创建|Create|使用|开始/.test(x.textContent)); if (b) { b.click(); return b.textContent.trim(); } return null; })()`);
    check('template modal confirm button clicked', !!confirm, String(confirm));
    const created = await waitFor(async () => {
      const r = await api('/mindmaps?session=' + encodeURIComponent(sid));
      return r.data && r.data.maps && r.data.maps.length >= 2 ? r.data : null;
    }, 8000);
    check('second map created from template', !!created, created ? 'maps=' + created.maps.length : 'none');
    await sleep(700);
    const switched = await cdp.eval(`(() => ({ maps: MM.app.getMap() ? (MM.core ? 0 : 0) : 0, nodes: MM.app.getMap().nodes.length, title: MM.app.getMap().title, mapCount: document.querySelectorAll('#mm-root .mm-rail__item').length, nodeEls: document.querySelectorAll('#mm-root .mm-node').length }))()`);
    check('canvas switched to newly created map', switched.mapCount >= 2 && switched.nodes >= 2 && switched.nodeEls >= 2, JSON.stringify(switched));
    await cdp.screenshot('mindmap-08-template-map.png');
  }

  // --- 6. presentation mode toggle ----------------------------------------
  console.log('\n[UI 6] presentation mode');
  await cdp.eval(`document.querySelector('#mm-root .mm-tbtn[data-act="present"]').click()`);
  await sleep(400);
  const pres = await cdp.eval(`(() => { const root = document.querySelector('#mm-root'); const b = root.getBoundingClientRect(); const cv = document.querySelector('#mm-root .mm-canvas'); const cb = cv ? cv.getBoundingClientRect() : null; const nodes = [...document.querySelectorAll('#mm-root .mm-node')].map(n => { const r = n.getBoundingClientRect(); return { x: Math.round(r.x), y: Math.round(r.y), w: Math.round(r.width), h: Math.round(r.height) }; }); return { cls: root.className, body: document.body.className, present: !!(document.querySelector('#mm-root .mm-canvas--present') || document.querySelector('#mm-root.mm-present')), root: { x: Math.round(b.x), y: Math.round(b.y), w: Math.round(b.width), h: Math.round(b.height) }, canvas: cb && { x: Math.round(cb.x), y: Math.round(cb.y), w: Math.round(cb.width), h: Math.round(cb.height) }, nodes }; })()`);
  check('presentation mode activates', pres.present === true, JSON.stringify(pres));
  check('presentation fills viewport', pres.root.x <= 1 && pres.root.y <= 1 && pres.root.w >= 1490 && pres.root.h >= 940, JSON.stringify(pres.root));
  check('presentation canvas has nodes visible inside viewport', pres.canvas && pres.canvas.w >= 1400 && nodesInside(pres.nodes, pres.canvas), JSON.stringify({ c: pres.canvas, n: pres.nodes }));
  await cdp.screenshot('mindmap-09-present.png');
  await cdp.eval(`document.dispatchEvent(new KeyboardEvent('keydown', { key: 'Escape', bubbles: true, cancelable: true }))`);
  await cdp.eval(`window.dispatchEvent(new KeyboardEvent('keydown', { key: 'Escape', bubbles: true, cancelable: true }))`);
  await sleep(400);
  const presOff = await cdp.eval(`(() => { const root = document.querySelector('#mm-root'); const cv = document.querySelector('#mm-root .mm-canvas'); const cb = cv ? cv.getBoundingClientRect() : null; const nodes = [...document.querySelectorAll('#mm-root .mm-node')].map(n => { const r = n.getBoundingClientRect(); return { x: Math.round(r.x), y: Math.round(r.y), w: Math.round(r.width), h: Math.round(r.height) }; }); return { cls: root.className, body: document.body.className, canvas: cb && { x: Math.round(cb.x), y: Math.round(cb.y), w: Math.round(cb.width), h: Math.round(cb.height) }, nodes }; })()`);
  check('Escape exits presentation mode', !/mm-present/.test(presOff.cls) && !/mm-presenting/.test(presOff.body), JSON.stringify(presOff));
  check('after exiting presentation canvas and nodes are restored on screen', presOff.canvas && presOff.canvas.x > 500 && nodesInside(presOff.nodes, presOff.canvas), JSON.stringify({ c: presOff.canvas, n: presOff.nodes }));

  // --- 7. tab switching keeps app alive, no unmount leaks ------------------
  console.log('\n[UI 7] switch team tabs and back');
  await cdp.eval(`document.querySelector('.tm-tab[data-tmtab="board"]').click()`);
  await sleep(300);
  const board = await cdp.eval(`(() => ({ boardHidden: document.querySelector('.tm-pane[data-tmpane="board"]').hidden, mmHidden: document.querySelector('.tm-pane[data-tmpane="mindmap"]').hidden, mounted: MM.app.isMounted() }))()`);
  check('board tab shows old task board pane', board.boardHidden === false && board.mmHidden === true, JSON.stringify(board));
  await cdp.eval(`document.querySelector('.tm-tab[data-tmtab="mindmap"]').click()`);
  await sleep(600);
  const back = await cdp.eval(`(() => ({ nodes: document.querySelectorAll('#mm-root .mm-node').length, mounted: MM.app.isMounted(), canvas: !!document.querySelector('#mm-root .mm-canvas') }))()`);
  check('mindmap tab remounts and renders after switching back', back.mounted === true && back.canvas && back.nodes >= 2, JSON.stringify(back));

  // --- 8. console errors ---------------------------------------------------
  console.log('\n[UI 8] console/runtime errors');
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
  try {
    if (edgeDir) fs.rmSync(path.dirname(edgeDir), { recursive: true, force: true });
  } catch {}
}