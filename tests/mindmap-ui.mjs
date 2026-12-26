// Real-browser UI test for the global Team outline page (团队大纲 + 智能体库).
//
// Boots an isolated harness server (throwaway PARABLE_HOME, NO session created)
// and a headless Edge instance, opens the Team page with no active conversation,
// and verifies the global team outline end-to-end through real DOM interactions.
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
const SHOT_CHILD = path.join(HERE, 'screenshots', 'team-outline-child.png');
const SHOT_PICKER = path.join(HERE, 'screenshots', 'team-outline-picker.png');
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

async function outline() {
  const r = await api('/team-outline');
  return r.data && r.data.outline ? r.data.outline : null;
}

async function waitOutline(pred, ms = 10000) {
  return await waitFor(async () => {
    const o = await outline();
    return o && pred(o) ? o : null;
  }, ms);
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

// Browser helper: click the first element matching selector, optionally within a team row by name.
const clickSelector = (sel) => cdp.eval(`(() => {
  const el = document.querySelector(${JSON.stringify(sel)});
  if (!el) return false;
  el.click();
  return true;
})()`);

const clickInTeam = (teamName, act) => cdp.eval(`(() => {
  const rows = [...document.querySelectorAll('#tm-outline-root .to-team')];
  const row = rows.find(r => (r.querySelector('.to-team__name') || {}).textContent === ${JSON.stringify(teamName)});
  if (!row) return false;
  const b = row.querySelector('[data-to-act="' + ${JSON.stringify(act)} + '"]');
  if (!b) return false;
  b.click();
  return true;
})()`);

const replaceRename = (name) => cdp.eval(`(() => {
  const ed = document.querySelector('#tm-outline-root .to-rename');
  if (!ed) return false;
  ed.focus();
  ed.value = ${JSON.stringify(name)};
  ed.dispatchEvent(new Event('input', { bubbles: true }));
  ed.dispatchEvent(new KeyboardEvent('keydown', { key: 'Enter', bubbles: true, cancelable: true }));
  return true;
})()`);

async function main() {
  if (!fs.existsSync(BIN)) throw new Error('parable binary not found: ' + BIN);
  if (!fs.existsSync(EDGE)) throw new Error('Edge not found: ' + EDGE);
  const HOME = fs.mkdtempSync(path.join(os.tmpdir(), 'parable-to-ui-'));
  edgeDir = path.join(HOME, 'edge-profile');
  fs.writeFileSync(path.join(HOME, 'config.toml'), 'name = "to-ui"\nlang = "zh"\npermission_mode = "full"\n');

  srvProc = spawn(BIN, ['--port', String(PORT), '--token', TOKEN, '--workspace', HOME], {
    cwd: REPO,
    env: { ...process.env, PARABLE_HOME: HOME, RUST_LOG: 'warn' },
    stdio: ['ignore', 'pipe', 'pipe'],
  });
  srvProc.stderr.on('data', (d) => process.stderr.write('[srv!] ' + d));
  const up = await waitFor(async () => (await api('/health')).status === 200, 20000);
  if (!up) throw new Error('server did not become healthy');
  console.log('server up on ' + PORT + ', home ' + HOME);

  // Seed two agent-library definitions. NO session is created for this whole test.
  const mkDef = async (name, color, description) => {
    const r = await api('/agents/defs', {
      method: 'POST',
      body: { name, description, color, model: '', system_prompt: '你是' + name + '。', scope: 'user', tools: [], enabled: true },
    });
    if (r.status !== 200) throw new Error('create agent failed: ' + r.status + ' ' + r.raw);
    return r.data.agent;
  };
  const coder = await mkDef('Coder', 'blue', '负责写代码与重构');
  const writer = await mkDef('Writer', 'green', '负责文档与说明');
  check('agent library seeded with two definitions (no session)', !!coder.id && !!writer.id, JSON.stringify([coder.id, writer.id]));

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

  // Open team page with NO active conversation.
  const opened = await cdp.eval(`(async () => {
    try { conv = null; await go('team'); return 'ok'; }
    catch (e) { return 'ERR:' + e.message; }
  })()`);
  check('team page opens with no conversation (conv=null)', opened === 'ok', String(opened));

  // --- 1. global empty state, no MM canvas, no conversation gate ------------
  console.log('\n[UI 1] global team outline default (no session)');
  const ready = await waitFor(async () => await cdp.eval(
    `!!document.querySelector('#tm-outline-root .to-page') && !!document.querySelector('#tm-outline-root [data-to-empty]')`
  ), 20000);
  check('global outline empty state rendered', !!ready);
  const s1 = await cdp.eval(`(() => {
    const root = document.querySelector('#tm-outline-root');
    const page = root && root.querySelector('.to-page');
    const pr = page ? page.getBoundingClientRect() : null;
    return {
      title: (document.querySelector('.pg-head h2') || {}).textContent || '',
      desc: (document.querySelector('.pg-head p') || {}).textContent || '',
      tabs: [...document.querySelectorAll('.tm-tab')].map(b => ({ id: b.dataset.tmtab, on: b.classList.contains('on'), text: b.textContent.trim() })),
      outlineVisible: !document.querySelector('#tm-pane-outline').hidden,
      agentsHidden: document.querySelector('#tm-pane-agents').hidden,
      hasCanvas: !!document.querySelector('.mm-canvas, .mm-node, .mm-outline-row'),
      mmMounted: !!(window.MM && MM.app && MM.app.isMounted && MM.app.isMounted()),
      empty: !!root.querySelector('[data-to-empty]'),
      text: root.textContent,
      pageRect: pr && { x: Math.round(pr.x), w: Math.round(pr.width), h: Math.round(pr.height) },
      conv: window.conv ? window.conv.id : null,
    };
  })()`);
  console.log('  state:', JSON.stringify({ ...s1, text: undefined }));
  check('page title is 团队大纲', s1.title === '团队大纲', s1.title);
  check('team page has exactly two tabs: outline + agents', s1.tabs.length === 2 && s1.tabs[0].id === 'outline' && s1.tabs[1].id === 'agents', JSON.stringify(s1.tabs));
  check('outline is the default active tab', s1.tabs[0].on === true && s1.outlineVisible === true && s1.agentsHidden === true);
  check('no conversation is active', s1.conv === null);
  check('no conversation gate in outline text', !/先打开一个会话|打开对话/.test(s1.text));
  check('old MM outline / canvas is not mounted', s1.mmMounted === false && s1.hasCanvas === false);
  check('outline pane fills team page width', s1.pageRect && s1.pageRect.w >= 800 && s1.pageRect.h >= 380, JSON.stringify(s1.pageRect));

  // --- 2. create root team + inline rename -> persisted without session -----
  console.log('\n[UI 2] create team + inline rename');
  await clickSelector('#tm-outline-root .to-empty [data-to-act="new-root"]');
  const teamInput = await waitFor(async () => await cdp.eval(`!!document.querySelector('#tm-outline-root .to-rename')`), 5000);
  check('new team opens inline rename input', !!teamInput);
  await replaceRename('红队');
  const rootSaved = await waitOutline(o => o.teams.length === 1 && o.teams[0].name === '红队');
  check('root team persisted globally without any session', !!rootSaved && rootSaved.revision >= 1, rootSaved && JSON.stringify(rootSaved.teams));
  const rowCount1 = await cdp.eval(`document.querySelectorAll('#tm-outline-root .to-team').length`);
  check('team row rendered', rowCount1 === 1);

  // --- 3. branch sub-team under root team -----------------------------------
  console.log('\n[UI 3] branch sub-team');
  await clickInTeam('红队', 'add-team');
  const subInput = await waitFor(async () => await cdp.eval(
    `document.querySelectorAll('#tm-outline-root .to-team').length === 2 && !!document.querySelector('#tm-outline-root .to-rename')`
  ), 5000);
  check('add sub-team creates nested row + inline editor', !!subInput);
  await replaceRename('红队-前端');
  const subSaved = await waitOutline(o => o.teams[0].teams.length === 1 && o.teams[0].teams[0].name === '红队-前端');
  check('sub-team persisted under parent', !!subSaved);
  const indented = await cdp.eval(`(() => {
    const rows = [...document.querySelectorAll('#tm-outline-root .to-team')];
    const a = parseInt(rows[0].style.paddingLeft || '0', 10), b = parseInt(rows[1].style.paddingLeft || '0', 10);
    return { a, b, deeper: b > a };
  })()`);
  check('sub-team row is indented deeper than parent', indented.deeper, JSON.stringify(indented));

  // --- 4. add a second top-level team ---------------------------------------
  console.log('\n[UI 4] add second top-level team');
  await clickSelector('#tm-outline-root .to-bar [data-to-act="new-root"]');
  const team2Input = await waitFor(async () => await cdp.eval(
    `document.querySelectorAll('#tm-outline-root .to-team').length === 3 && !!document.querySelector('#tm-outline-root .to-rename')`
  ), 5000);
  check('second root team editor opened', !!team2Input);
  await replaceRename('蓝队');
  const twoRoots = await waitOutline(o => o.teams.length === 2 && o.teams[1].name === '蓝队');
  check('two top-level teams persisted', !!twoRoots);

  // --- 5. add agent from library into sub-team ------------------------------
  console.log('\n[UI 5] add agent from library to sub-team');
  await clickInTeam('红队-前端', 'add-agent');
  const picker = await waitFor(async () => await cdp.eval(`!!document.querySelector('[data-to-picker] .to-pick')`), 8000);
  check('agent picker opens with library entries', !!picker);
  const pickNames = await cdp.eval(`[...document.querySelectorAll('[data-to-picker] .to-pick__name')].map(x => x.textContent.trim())`);
  check('picker lists both library agents', pickNames.some(x => x.includes('Coder')) && pickNames.some(x => x.includes('Writer')), JSON.stringify(pickNames));
  await cdp.eval(`document.querySelector('[data-to-pick="user|' + ${JSON.stringify(coder.id)} + '"]').click()`);
  const subAgentSaved = await waitOutline(o => o.teams[0].teams[0].agents.length === 1 && o.teams[0].teams[0].agents[0].agentId === coder.id);
  check('agent node persisted inside sub-team as library reference', !!subAgentSaved, subAgentSaved && JSON.stringify(subAgentSaved.teams[0].teams[0].agents));
  const nodeInSub = await cdp.eval(`(() => {
    const row = document.querySelector('#tm-outline-root .to-branch[data-branch] .to-branch .to-agent');
    return row ? { name: (row.querySelector('.to-agent__name') || {}).textContent, meta: (row.querySelector('.to-agent__meta') || {}).textContent } : null;
  })()`);
  check('agent row shows library name and metadata', nodeInSub && nodeInSub.name === coder.name && /用户/.test(nodeInSub.meta || ''), JSON.stringify(nodeInSub));

  // --- 6. reuse same agent in another team ----------------------------------
  console.log('\n[UI 6] reuse same agent in another team');
  await clickInTeam('蓝队', 'add-agent');
  const picker2 = await waitFor(async () => await cdp.eval(`!!document.querySelector('[data-to-picker] .to-pick')`), 8000);
  check('picker reopens for second team', !!picker2);
  const useText = await cdp.eval(`(() => { const b = document.querySelector('[data-to-pick="user|' + ${JSON.stringify(coder.id)} + '"]'); return b ? b.querySelector('.to-pick__use').textContent.trim() : ''; })()`);
  check('picker shows reuse count 已使用 1 次 for existing node', useText === '已使用 1 次', useText);
  await cdp.eval(`document.querySelector('[data-to-pick="user|' + ${JSON.stringify(coder.id)} + '"]').click()`);
  const reused = await waitOutline(o => o.teams[1].agents.length === 1 && o.teams[1].agents[0].agentId === coder.id);
  const nodeIds = reused ? [reused.teams[0].teams[0].agents[0].id, reused.teams[1].agents[0].id] : [];
  check('same agent referenced by two independent placement nodes', !!reused && nodeIds[0] !== nodeIds[1], JSON.stringify(nodeIds));
  check('agent library still has both definitions (reuse, not move)', (await api('/agents/defs')).data.agents.length === 2);

  // --- 7. add second agent via picker search --------------------------------
  console.log('\n[UI 7] picker search + add Writer to root team');
  await clickInTeam('红队', 'add-agent');
  await waitFor(async () => await cdp.eval(`!!document.querySelector('[data-to-pick-search]')`), 8000);
  const filtered = await cdp.eval(`(() => {
    const inp = document.querySelector('[data-to-pick-search]');
    inp.value = 'Wri';
    inp.dispatchEvent(new Event('input', { bubbles: true }));
    const names = [...document.querySelectorAll('[data-to-picker] .to-pick__name')].map(x => x.textContent.trim());
    return { count: names.length, names };
  })()`);
  check('picker search filters to matching library agent', filtered.count === 1 && filtered.names[0].includes('Writer'), JSON.stringify(filtered));
  await cdp.screenshot(SHOT_PICKER);
  await cdp.eval(`document.querySelector('[data-to-pick="user|' + ${JSON.stringify(writer.id)} + '"]').click()`);
  const threeNodes = await waitOutline(o => o.teams[0].agents.length === 1 && o.teams[0].agents[0].agentId === writer.id);
  check('third agent node added to root team', !!threeNodes);
  await waitFor(async () => await cdp.eval(`document.querySelectorAll('#tm-outline-root .to-agent').length === 3`), 5000);
  const reuseBadges = await cdp.eval(`(() => {
    const badges = [...document.querySelectorAll('#tm-outline-root .to-agent__reuse')].map(x => x.textContent.trim());
    const names = [...document.querySelectorAll('#tm-outline-root .to-agent__name')].map(x => x.textContent.trim());
    const meta = document.querySelector('#tm-outline-root .to-bar__stat').textContent.trim();
    return { badges, names, meta };
  })()`);
  check('reuse badge 复用 ×2 shown on both Coder nodes', reuseBadges.badges.length === 2 && reuseBadges.badges.every(t => t === '复用 ×2'), JSON.stringify(reuseBadges));
  check('outline tree lists 3 agent nodes and bar stats', reuseBadges.names.filter(n => n === 'Coder').length === 2 && reuseBadges.names.includes('Writer') && /3 支队伍/.test(reuseBadges.meta) && /3 个智能体节点/.test(reuseBadges.meta), JSON.stringify(reuseBadges));
  await sleep(300);
  await cdp.screenshot(SHOT);

  // --- 8. rename team + collapse/expand sub-team persisted ------------------
  console.log('\n[UI 8] rename team, collapse/expand');
  await clickInTeam('红队-前端', 'rename');
  const renameOpen = await waitFor(async () => await cdp.eval(`!!document.querySelector('#tm-outline-root .to-rename')`), 4000);
  check('rename button opens inline editor', !!renameOpen);
  await replaceRename('前端组');
  const renamed = await waitOutline(o => o.teams[0].teams[0].name === '前端组');
  check('renamed sub-team persisted', !!renamed);
  await clickInTeam('前端组', 'toggle');
  const collapsed = await waitOutline(o => o.teams[0].teams[0].collapsed === true);
  check('collapsed state persisted', !!collapsed);
  await waitFor(async () => await cdp.eval(`document.querySelectorAll('#tm-outline-root .to-agent').length === 2`), 5000);
  const afterCollapse = await cdp.eval(`(() => {
    const row = [...document.querySelectorAll('#tm-outline-root .to-team')].find(r => (r.querySelector('.to-team__name') || {}).textContent === '前端组');
    return { visibleAgents: document.querySelectorAll('#tm-outline-root .to-agent').length, caret: row ? row.querySelector('.to-caret').textContent.trim() : null, expanded: row ? row.getAttribute('aria-expanded') : null };
  })()`);
  check('collapsed sub-team hides its agent row and flips caret', afterCollapse.visibleAgents === 2 && afterCollapse.caret === '▸' && afterCollapse.expanded === 'false', JSON.stringify(afterCollapse));
  await cdp.screenshot(SHOT_CHILD);
  await clickInTeam('前端组', 'toggle');
  await waitOutline(o => o.teams[0].teams[0].collapsed === false);
  await waitFor(async () => await cdp.eval(`document.querySelectorAll('#tm-outline-root .to-agent').length === 3`), 5000);
  check('expanding restores nested agent row', true);

  // --- 9. delete team with confirmation; library definitions untouched ------
  console.log('\n[UI 9] delete team with confirmation');
  await clickInTeam('蓝队', 'delete-team');
  await sleep(400); // confirm button arm delay
  const confirmOpen = await cdp.eval(`!!document.querySelector('#cfm.open')`);
  check('delete team asks for confirmation', confirmOpen);
  if (confirmOpen) await cdp.eval(`document.querySelector('#cfm [data-cf="1"]').click()`);
  const blueGone = await waitOutline(o => o.teams.length === 1 && !o.teams.some(t => t.name === '蓝队'));
  check('blue team (and its agent node) deleted on server', !!blueGone);
  const defsAfterDelete = (await api('/agents/defs')).data.agents || [];
  check('deleting team keeps agent library definitions', defsAfterDelete.length === 2, JSON.stringify(defsAfterDelete.map(d => d.id)));
  const nodesAfterDelete = await waitFor(async () => await cdp.eval(`document.querySelectorAll('#tm-outline-root .to-agent').length === 2`), 5000);
  check('outline DOM reflects deletion', !!nodesAfterDelete);

  // --- 10. full page reload: persisted outline still works with no conv -----
  console.log('\n[UI 10] reload page, reopen team page with no conversation');
  await cdp.send('Page.reload', { ignoreCache: true });
  const booted2 = await waitFor(async () => await cdp.eval(
    `document.readyState === 'complete' && typeof go === 'function' && typeof api === 'function' && typeof S === 'object'`
  ), 30000);
  check('page rebooted after reload', !!booted2);
  const opened2 = await cdp.eval(`(async () => {
    try { conv = null; await go('team'); return 'ok'; }
    catch (e) { return 'ERR:' + e.message; }
  })()`);
  check('reopened team page with no conversation after reload', opened2 === 'ok', String(opened2));
  const persisted = await waitFor(async () => await cdp.eval(
    `document.querySelectorAll('#tm-outline-root .to-team').length === 2 && document.querySelectorAll('#tm-outline-root .to-agent').length === 2`
  ), 20000);
  check('persisted teams and agent nodes restored after reload', !!persisted);
  const reloadedState = await cdp.eval(`(() => ({
    teams: [...document.querySelectorAll('#tm-outline-root .to-team__name')].map(x => x.textContent.trim()),
    agents: [...document.querySelectorAll('#tm-outline-root .to-agent__name')].map(x => x.textContent.trim()),
    save: (document.querySelector('#tm-outline-root [data-to-save]') || {}).textContent || '',
  }))()`);
  check('reloaded tree has 红队 -> 前端组 with Coder and Writer', reloadedState.teams.join('|') === '红队|前端组' && reloadedState.agents.filter(n => n === 'Coder').length === 1 && reloadedState.agents.includes('Writer'), JSON.stringify(reloadedState));
  check('save indicator shows 已保存 · rev N', /^已保存 · rev \d+$/.test(reloadedState.save), reloadedState.save);

  // --- 11. tabs: agent library works without session; outline stays DOM -----
  console.log('\n[UI 11] switch tabs; agent library still available');
  await cdp.eval(`document.querySelector('.tm-tab[data-tmtab="agents"]').click()`);
  await sleep(350);
  const agents = await cdp.eval(`(() => ({
    outlineHidden: document.querySelector('#tm-pane-outline').hidden,
    agentsHidden: document.querySelector('#tm-pane-agents').hidden,
    rows: document.querySelectorAll('#ag-list [data-agerow]').length,
    hasAdd: !!document.querySelector('#ag-add'),
  }))()`);
  check('agent library tab shows both defs without session', agents.agentsHidden === false && agents.outlineHidden === true && agents.rows === 2 && agents.hasAdd, JSON.stringify(agents));
  await cdp.eval(`document.querySelector('.tm-tab[data-tmtab="outline"]').click()`);
  await sleep(400);
  const back = await cdp.eval(`(() => ({
    teams: document.querySelectorAll('#tm-outline-root .to-team').length,
    agents: document.querySelectorAll('#tm-outline-root .to-agent').length,
    outlineHidden: document.querySelector('#tm-pane-outline').hidden,
    mmMounted: !!(window.MM && MM.app && MM.app.isMounted && MM.app.isMounted()),
  }))()`);
  check('switching back restores global outline without MM mount', back.outlineHidden === false && back.mmMounted === false && back.teams === 2 && back.agents === 2, JSON.stringify(back));

  // --- 12. console errors ---------------------------------------------------
  console.log('\n[UI 12] console/runtime errors');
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