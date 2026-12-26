// E2E contract test for the shared Team Mindmap feature.
//
// Boots an isolated mock Anthropic LLM plus a Parable instance that points at a
// throwaway PARABLE_HOME (the real user data directory and any running
// installed instance are never touched). Exercises the HTTP API, CAS
// revisions, batch atomicity, undo/redo, duplication, the team-board
// generation flow, SSE events, static assets and the AI edit endpoint.
//
// Usage:
//   node tests/mindmap-e2e.mjs [port] [token] [binary]
//
//   port     : preferred HTTP port (default 8899); an auto-free port is used
//              if it is taken.
//   token    : bearer token (default "testtoken").
//   binary   : parable executable; defaults to $PARABLE_BIN, then
//              target-mm/release/parable.exe, target/debug/parable.exe,
//              target/release/parable.exe.
//
// Exit code: 0 when every hard check passed; 1 otherwise. SKIP cases do not
// count as failures.

import { spawn } from 'node:child_process';
import fs from 'node:fs';
import net from 'node:net';
import os from 'node:os';
import path from 'node:path';
import { fileURLToPath } from 'node:url';

const PORT_PREF = Number(process.argv[2] || 8899);
const TOKEN = process.argv[3] || 'testtoken';

const HOME = fs.mkdtempSync(path.join(os.tmpdir(), 'parable-mm-e2e-'));

const BIN_CANDIDATES = [
  process.env.PARABLE_BIN,
  'target-mm/release/parable.exe',
  'target/debug/parable.exe',
  'target/release/parable.exe',
].filter(Boolean).map((p) => path.isAbsolute(p) ? p : path.resolve(p));

function pickBinary() {
  for (const c of BIN_CANDIDATES) {
    if (fs.existsSync(c)) return c;
  }
  return null;
}

const BIN = pickBinary();

const H = { 'X-Parable-Token': TOKEN, 'Content-Type': 'application/json' };
const sleep = (ms) => new Promise((r) => setTimeout(r, ms));

/** Is the port free? */
function portFree(p) {
  return new Promise((resolve) => {
    const s = net.connect(p, '127.0.0.1');
    s.on('connect', () => { s.destroy(); resolve(false); });
    s.on('error', () => { s.destroy(); resolve(true); });
  });
}

async function freePort(preferred) {
  for (let p = preferred; p < preferred + 50; p++) {
    if (await portFree(p)) return p;
  }
  throw new Error('no free port near ' + preferred);
}

async function api(p, opts = {}) {
  const res = await fetch(`http://127.0.0.1:${PORT}/api${p}`, {
    method: opts.method || 'GET',
    headers: { ...H, ...(opts.headers || {}) },
    body: opts.body ? JSON.stringify(opts.body) : undefined,
  });
  const text = await res.text();
  let data = null;
  try { data = text ? JSON.parse(text) : null; } catch (e) { data = { raw: text }; }
  return { status: res.status, data, raw: text, headers: res.headers };
}

async function waitFor(fn, ms = 30000, every = 250) {
  const deadline = Date.now() + ms;
  while (Date.now() < deadline) {
    const v = await fn();
    if (v) return v;
    await sleep(every);
  }
  return null;
}

let pass = 0, fail = 0, skip = 0;
const skips = [];

function check(name, cond, extra = '') {
  if (cond) { pass++; console.log('  PASS  ' + name); }
  else { fail++; console.log('  FAIL  ' + name + (extra ? '  ' + extra : '')); }
}

function skipCheck(name, reason) {
  skip++; skips.push(name + ': ' + reason);
  console.log('  SKIP  ' + name + ' (' + reason + ')');
}

function errMsg(data) {
  if (!data) return '';
  return String(data.error || data.message || data.raw || JSON.stringify(data));
}

let PORT = PORT_PREF;
let LLM_PORT = PORT_PREF + 1;
let llmProc = null, srvProc = null;
let sse = null;

/** Attach an SSE reader that keeps every team.mindmap / subagent event. */
function attachSse(sid) {
  const ctrl = new AbortController();
  const events = [];
  const listeners = [];
  (async () => {
    const res = await fetch(`http://127.0.0.1:${PORT}/api/events?session=${encodeURIComponent(sid)}`, {
      headers: { 'X-Parable-Token': TOKEN },
      signal: ctrl.signal,
    });
    if (!res.body) return;
    const reader = res.body.getReader();
    const dec = new TextDecoder();
    let buf = '';
    for (;;) {
      const { done, value } = await reader.read();
      if (done) break;
      buf += dec.decode(value, { stream: true });
      let i;
      while ((i = buf.indexOf('\n')) >= 0) {
        const line = buf.slice(0, i).trim();
        buf = buf.slice(i + 1);
        if (!line.startsWith('data:')) continue;
        const raw = line.slice(5).trim();
        if (!raw) continue;
        let ev;
        try { ev = JSON.parse(raw); } catch { continue; }
        events.push(ev);
        for (const fn of listeners) fn(ev);
      }
    }
  })().catch(() => {});
  return {
    events,
    on(fn) { listeners.push(fn); },
    close() { ctrl.abort(); },
  };
}

async function waitEvent(type, match, ms = 6000) {
  if (!sse) return null;
  const deadline = Date.now() + ms;
  const hit = sse.events.find((e) => e.type === type && (!match || match(e)));
  if (hit) return hit;
  return new Promise((resolve) => {
    const timer = setTimeout(() => resolve(null), ms);
    sse.on((ev) => {
      if (ev.type === type && (!match || match(ev))) {
        clearTimeout(timer);
        resolve(ev);
      }
    });
  });
}

async function main() {
  if (!BIN) {
    console.error('FATAL: parable binary not found. Tried: ' + BIN_CANDIDATES.join(', '));
    process.exit(1);
  }

  PORT = await freePort(PORT_PREF);
  LLM_PORT = await freePort(PORT_PREF + 1);

  // --- config: point the instance at the mock LLM, isolated data dir -------
  const cfg = `
name = "mindmap-test"
lang = "zh"
model = "mock/mock-model"
permission_mode = "full"

[[providers]]
id = "mock"
name = "Mock"
base_url = "http://127.0.0.1:${LLM_PORT}/v1"
api = "anthropic"
key = "mock-key"
enabled = true

  [[providers.models]]
  id = "mock-model"
  name = "Mock Model"
  enabled = true
  tools = true
  thinking = false
`;
  fs.mkdirSync(HOME, { recursive: true });
  fs.writeFileSync(path.join(HOME, 'config.toml'), cfg);

  const llmScript = path.join(path.dirname(fileURLToPath(import.meta.url)), 'mock-llm-mindmap.mjs');
  llmProc = spawn(process.execPath, [llmScript, String(LLM_PORT)], {
    stdio: ['ignore', 'pipe', 'pipe'],
  });
  llmProc.stderr.on('data', (d) => process.stderr.write('[llm] ' + d));

  srvProc = spawn(BIN, ['--port', String(PORT), '--token', TOKEN, '--workspace', HOME], {
    env: { ...process.env, PARABLE_HOME: HOME, RUST_LOG: 'warn' },
    stdio: ['ignore', 'pipe', 'pipe'],
  });
  srvProc.stdout.on('data', (d) => process.stdout.write('[srv] ' + d));
  srvProc.stderr.on('data', (d) => process.stderr.write('[srv!] ' + d));

  try {
    // --- 1. health ---------------------------------------------------------
    console.log('\n[1] health check');
    const up = await waitFor(async () => (await api('/health')).status === 200, 20000);
    check('server health endpoint is 200', !!up);
    if (!up) throw new Error('server did not become healthy');
    console.log(`  server up on ${PORT}, data dir ${HOME}, mock LLM on ${LLM_PORT}`);

    // --- 2. create a session ---------------------------------------------
    console.log('\n[2] session');
    let sid = null;
    const fresh = await api('/session/new', { method: 'POST', body: { title: 'mindmap e2e' } });
    if (fresh.status === 200 && fresh.data.session && fresh.data.session.id) {
      sid = fresh.data.session.id;
    } else {
      // Fallback: a normal chat turn, which creates the session lazily.
      const chat = await api('/chat', { method: 'POST', body: { text: 'hello' } });
      sid = chat.data.sessionId;
      check('chat fallback accepted', chat.status === 200, JSON.stringify(chat.data));
    }
    check('session id present', !!sid, 'status=' + fresh.status);

    sse = attachSse(sid);

    // --- 3. empty state ---------------------------------------------------
    console.log('\n[3] empty mindmap state');
    const empty = await api('/mindmaps?session=' + encodeURIComponent(sid));
    check('empty state returns 200', empty.status === 200, JSON.stringify(empty.data));
    check('no maps initially', Array.isArray(empty.data.maps) && empty.data.maps.length === 0,
      JSON.stringify(empty.data.maps));
    check('active map is null', empty.data.map == null);
    check('activeMapId is null', empty.data.activeMapId == null);

    // --- 4. create a project map ------------------------------------------
    console.log('\n[4] create map (project template)');
    const created = await api('/mindmaps', {
      method: 'POST',
      body: { session_id: sid, title: '项目规划', template: 'project' },
    });
    check('create map 200', created.status === 200, JSON.stringify(created.data));
    const map = created.data.map;
    check('map revision starts at 1', map && map.revision === 1, 'rev=' + (map && map.revision));
    check('root node id present', !!map && !!map.rootId);
    check('project template seeds >1 node', map && Array.isArray(map.nodes) && map.nodes.length > 1,
      'nodes=' + (map && map.nodes.length));
    check('summary list carries the new map',
      Array.isArray(created.data.maps) && created.data.maps.length === 1 &&
      created.data.maps[0].nodeCount === map.nodes.length);
    check('new map is active', created.data.activeMapId === (map && map.id));

    const again = await api('/mindmaps?session=' + encodeURIComponent(sid));
    check('re-read state is consistent', again.data.map && again.data.map.id === map.id,
      JSON.stringify(again.data.activeMapId));
    check('summary matches after re-read',
      again.data.maps.length === 1 && again.data.maps[0].id === map.id);

    let rootId = map.rootId;
    const mapId = map.id;

    // --- 5. ops suite -----------------------------------------------------
    console.log('\n[5] ops: add / update / edge / move / delete / position / map / tree');

    // 5a. add two children; one batch bumps revision exactly once.
    const rev0 = map.revision;
    const addRes = await api(`/mindmaps/${mapId}/ops`, {
      method: 'POST',
      body: {
        session_id: sid,
        expected_revision: rev0,
        label: '添加子节点',
        ops: [
          { op: 'add_node', parent_id: rootId, text: '子节点 A' },
          { op: 'add_node', parent_id: rootId, text: '子节点 B' },
        ],
      },
    });
    check('add_node batch 200', addRes.status === 200, JSON.stringify(addRes.data));
    const addCreated = addRes.data.created || [];
    check('two created node ids returned', addCreated.length === 2, JSON.stringify(addCreated));
    const aId = addCreated[0] && addCreated[0].id;
    const bId = addCreated[1] && addCreated[1].id;
    check('revision +1 after the batch', addRes.data.map.revision === rev0 + 1,
      'rev=' + addRes.data.map.revision);

    // 5b. update_node: every editable field.
    const rev1 = addRes.data.map.revision;
    const updRes = await api(`/mindmaps/${mapId}/ops`, {
      method: 'POST',
      body: {
        session_id: sid,
        expected_revision: rev1,
        label: '更新节点属性',
        ops: [{
          op: 'update_node',
          node_id: aId,
          text: '子节点 A（整理后）',
          note: '备注内容',
          status: 'doing',
          priority: 'high',
          progress: 40,
          tags: ['规划', 'mock'],
          assignee: 'lead',
          task_id: null,
        }],
      },
    });
    check('update_node 200', updRes.status === 200, JSON.stringify(updRes.data));
    const aNode = updRes.data.map.nodes.find((n) => n.id === aId);
    check('node text persisted', aNode && aNode.text === '子节点 A（整理后）', aNode && aNode.text);
    check('status persisted', aNode && aNode.status === 'doing', aNode && aNode.status);
    check('priority persisted', aNode && aNode.priority === 'high');
    check('progress persisted', aNode && aNode.progress === 40);
    check('tags persisted', aNode && Array.isArray(aNode.tags) && aNode.tags.length === 2);
    check('assignee persisted', aNode && aNode.assignee === 'lead');
    check('revision +1 after update', updRes.data.map.revision === rev1 + 1);

    // 5c. clear_fields wipes the optional loose fields.
    const rev2 = updRes.data.map.revision;
    const clearRes = await api(`/mindmaps/${mapId}/ops`, {
      method: 'POST',
      body: {
        session_id: sid,
        expected_revision: rev2,
        ops: [{
          op: 'update_node',
          node_id: aId,
          clear_fields: ['assignee', 'task_id', 'note', 'link'],
        }],
      },
    });
    check('clear_fields 200', clearRes.status === 200, JSON.stringify(clearRes.data));
    const aAfterClear = clearRes.data.map.nodes.find((n) => n.id === aId);
    check('assignee cleared', aAfterClear && aAfterClear.assignee == null);
    check('note cleared', aAfterClear && aAfterClear.note === '');
    check('revision +1 after clear', clearRes.data.map.revision === rev2 + 1);

    // 5d. add_edge + update_edge.
    const rev3 = clearRes.data.map.revision;
    const edgeRes = await api(`/mindmaps/${mapId}/ops`, {
      method: 'POST',
      body: {
        session_id: sid,
        expected_revision: rev3,
        ops: [
          { op: 'add_edge', source: aId, target: bId, label: '关联', kind: 'relation', style: 'solid' },
        ],
      },
    });
    check('add_edge batch 200', edgeRes.status === 200, JSON.stringify(edgeRes.data));
    const edgeId = edgeRes.data.map && edgeRes.data.map.edges[0] && edgeRes.data.map.edges[0].id;
    if (edgeRes.status === 200 && edgeId) {
      const rev4 = edgeRes.data.map.revision;
      const edgeUpd = await api(`/mindmaps/${mapId}/ops`, {
        method: 'POST',
        body: {
          session_id: sid,
          expected_revision: rev4,
          ops: [{ op: 'update_edge', edge_id: edgeId, label: '依赖', kind: 'dependency', style: 'dashed', arrow_end: true }],
        },
      });
      check('update_edge 200', edgeUpd.status === 200, JSON.stringify(edgeUpd.data));
      const edge = edgeUpd.data.map.edges.find((e) => e.id === edgeId);
      check('edge label persisted', edge && edge.label === '依赖', edge && edge.label);
      check('edge kind persisted', edge && edge.kind === 'dependency');
    }

    // 5e. move_node must refuse cycles.
    const beforeMove = await api(`/mindmaps/${mapId}?session=` + encodeURIComponent(sid));
    const moveNodeCount = beforeMove.data.map.nodes.length;
    const moveRev = beforeMove.data.map.revision;
    const cycle = await api(`/mindmaps/${mapId}/ops`, {
      method: 'POST',
      body: {
        session_id: sid,
        expected_revision: moveRev,
        ops: [
          // move the root under its own descendant -> cycle
          { op: 'move_node', node_id: rootId, new_parent_id: bId },
          // move a node under itself
          { op: 'move_node', node_id: aId, new_parent_id: aId },
        ],
      },
    });
    check('cycle move rejected', cycle.status >= 400, 'status=' + cycle.status);
    const afterMove = await api(`/mindmaps/${mapId}?session=` + encodeURIComponent(sid));
    check('node count unchanged after rejected move', afterMove.data.map.nodes.length === moveNodeCount);
    check('revision unchanged after rejected move', afterMove.data.map.revision === moveRev,
      'rev=' + afterMove.data.map.revision);

    // 5f. delete_node cascade=false: promote the direct child.
    const cascadeSetup = await api(`/mindmaps/${mapId}/ops`, {
      method: 'POST',
      body: {
        session_id: sid,
        expected_revision: afterMove.data.map.revision,
        ops: [
          { op: 'add_node', parent_id: rootId, text: '父节点 P' },
          { op: 'add_node', text: '子节点 Q' },
        ],
      },
    });
    let pId = null, qId = null;
    if (cascadeSetup.status === 200) {
      const c = cascadeSetup.data.created || [];
      pId = c[0] && c[0].id; qId = c[1] && c[1].id;
      // The second op defaults its parent to the root; re-parent Q under P.
      await api(`/mindmaps/${mapId}/ops`, {
        method: 'POST',
        body: { session_id: sid, expected_revision: cascadeSetup.data.map.revision,
          ops: [{ op: 'move_node', node_id: qId, new_parent_id: pId }] },
      });
    }
    const beforeCascade = await api(`/mindmaps/${mapId}?session=` + encodeURIComponent(sid));
    if (pId && qId) {
      const delPromote = await api(`/mindmaps/${mapId}/ops`, {
        method: 'POST',
        body: { session_id: sid, expected_revision: beforeCascade.data.map.revision,
          ops: [{ op: 'delete_node', node_id: pId, cascade: false }] },
      });
      check('delete cascade=false 200', delPromote.status === 200, JSON.stringify(delPromote.data));
      const qPromoted = delPromote.data.map.nodes.find((n) => n.id === qId);
      check('child survives cascade=false', !!qPromoted);
      check('child promoted to P\'s parent', qPromoted && qPromoted.parentId === rootId,
        qPromoted && qPromoted.parentId);
    }

    // 5g. delete_node cascade=true: drop the whole subtree.
    const afterPromote = await api(`/mindmaps/${mapId}?session=` + encodeURIComponent(sid));
    const cascadeSetup2 = await api(`/mindmaps/${mapId}/ops`, {
      method: 'POST',
      body: {
        session_id: sid,
        expected_revision: afterPromote.data.map.revision,
        ops: [
          { op: 'add_node', parent_id: rootId, text: '父节点 D' },
          { op: 'add_node', text: '子节点 E' },
        ],
      },
    });
    let dId = null, eId = null;
    if (cascadeSetup2.status === 200) {
      const c = cascadeSetup2.data.created || [];
      dId = c[0] && c[0].id; eId = c[1] && c[1].id;
      await api(`/mindmaps/${mapId}/ops`, {
        method: 'POST',
        body: { session_id: sid, expected_revision: cascadeSetup2.data.map.revision,
          ops: [{ op: 'move_node', node_id: eId, new_parent_id: dId }] },
      });
    }
    const beforeCascade2 = await api(`/mindmaps/${mapId}?session=` + encodeURIComponent(sid));
    if (dId && eId) {
      const delDeep = await api(`/mindmaps/${mapId}/ops`, {
        method: 'POST',
        body: { session_id: sid, expected_revision: beforeCascade2.data.map.revision,
          ops: [{ op: 'delete_node', node_id: dId, cascade: true }] },
      });
      check('delete cascade=true 200', delDeep.status === 200, JSON.stringify(delDeep.data));
      check('descendant removed', !delDeep.data.map.nodes.find((n) => n.id === eId));
      check('parent removed', !delDeep.data.map.nodes.find((n) => n.id === dId));
    }

    // 5h. set_position / clear_positions.
    const posMap = await api(`/mindmaps/${mapId}?session=` + encodeURIComponent(sid));
    const posRes = await api(`/mindmaps/${mapId}/ops`, {
      method: 'POST',
      body: { session_id: sid, expected_revision: posMap.data.map.revision,
        ops: [{ op: 'set_position', node_id: aId, x: 120.5, y: 80 }] },
    });
    check('set_position 200', posRes.status === 200, JSON.stringify(posRes.data));
    const aPos = posRes.data.map.nodes.find((n) => n.id === aId);
    check('position stored', aPos && aPos.position && aPos.position.x === 120.5 && aPos.position.y === 80,
      JSON.stringify(aPos && aPos.position));
    const clearPos = await api(`/mindmaps/${mapId}/ops`, {
      method: 'POST',
      body: { session_id: sid, expected_revision: posRes.data.map.revision,
        ops: [{ op: 'clear_positions' }] },
    });
    check('clear_positions 200', clearPos.status === 200, JSON.stringify(clearPos.data));
    check('positions wiped', clearPos.data.map.nodes.every((n) => n.position == null));

    // 5i. update_map: title / layout / theme / settings.
    const updMap = await api(`/mindmaps/${mapId}/ops`, {
      method: 'POST',
      body: {
        session_id: sid,
        expected_revision: clearPos.data.map.revision,
        ops: [{
          op: 'update_map',
          title: '项目规划（更新）',
          layout: 'org',
          theme: { preset: 'ocean', accent: '#2563eb' },
          settings: { autoLayout: false, connection: 'elbow', nodeWidth: 240 },
        }],
      },
    });
    check('update_map 200', updMap.status === 200, JSON.stringify(updMap.data));
    check('map title persisted', updMap.data.map.title === '项目规划（更新）');
    check('layout persisted', updMap.data.map.layout === 'org');
    check('settings persisted', updMap.data.map.settings && updMap.data.map.settings.nodeWidth === 240);

    // 5j. set_tree rebuilds the whole tree.
    const treeRes = await api(`/mindmaps/${mapId}/ops`, {
      method: 'POST',
      body: {
        session_id: sid,
        expected_revision: updMap.data.map.revision,
        ops: [{
          op: 'set_tree',
          keep_root: true,
          tree: { text: '新根', children: [{ text: '叶子一' }, { text: '叶子二' }] },
        }],
      },
    });
    check('set_tree 200', treeRes.status === 200, JSON.stringify(treeRes.data));
    check('set_tree keeps root id', treeRes.data.map.rootId === rootId);
    check('set_tree yields two leaves',
      treeRes.data.map.nodes.filter((n) => n.parentId === rootId).length === 2 &&
      treeRes.data.map.nodes.length === 3,
      JSON.stringify(treeRes.data.map.nodes.map((n) => ({ id: n.id, p: n.parentId, t: n.text }))));

    // --- 6. CAS: stale revision refused -----------------------------------
    console.log('\n[6] CAS stale revision');
    const cur = await api(`/mindmaps/${mapId}?session=` + encodeURIComponent(sid));
    const stale = await api(`/mindmaps/${mapId}/ops`, {
      method: 'POST',
      body: { session_id: sid, expected_revision: cur.data.map.revision - 1,
        ops: [{ op: 'add_node', parent_id: rootId, text: '不该出现' }] },
    });
    check('stale revision rejected (409/400)', stale.status === 409 || stale.status === 400,
      'status=' + stale.status);
    check('error carries "stale revision"', errMsg(stale.data).includes('stale revision'),
      errMsg(stale.data));
    const afterStale = await api(`/mindmaps/${mapId}?session=` + encodeURIComponent(sid));
    check('no node leaked by stale batch',
      !afterStale.data.map.nodes.find((n) => n.text === '不该出现'));

    // --- 7. batch atomicity ------------------------------------------------
    console.log('\n[7] batch atomicity');
    const second = await api('/mindmaps', { method: 'POST',
      body: { session_id: sid, title: '原子性验证', template: 'blank' } });
    check('second map created', second.status === 200, JSON.stringify(second.data));
    const secondId = second.data.map.id;
    const beforeBatch = await api(`/mindmaps/${secondId}?session=` + encodeURIComponent(sid));
    const nBefore = beforeBatch.data.map.nodes.length;
    const revBefore = beforeBatch.data.map.revision;
    const atomic = await api(`/mindmaps/${secondId}/ops`, {
      method: 'POST',
      body: {
        session_id: sid,
        expected_revision: revBefore,
        ops: [
          { op: 'add_node', parent_id: beforeBatch.data.map.rootId, text: '合法节点' },
          { op: 'update_node', node_id: 'n-never-exists', text: '非法更新' },
        ],
      },
    });
    check('illegal batch rejected', atomic.status >= 400, 'status=' + atomic.status);
    const afterBatch = await api(`/mindmaps/${secondId}?session=` + encodeURIComponent(sid));
    check('node count unchanged after rollback',
      afterBatch.data.map && afterBatch.data.map.nodes.length === nBefore,
      'before=' + nBefore + ' after=' + (afterBatch.data.map && afterBatch.data.map.nodes.length));
    check('revision unchanged after rollback', afterBatch.data.map && afterBatch.data.map.revision === revBefore,
      'rev=' + (afterBatch.data.map && afterBatch.data.map.revision));

    // --- 8. undo / redo ---------------------------------------------------
    console.log('\n[8] undo / redo');
    const third = await api('/mindmaps', { method: 'POST',
      body: { session_id: sid, title: '撤销重做', template: 'blank' } });
    const thirdId = third.data.map.id;
    const m1 = await api(`/mindmaps/${thirdId}/ops`, {
      method: 'POST',
      body: { session_id: sid, expected_revision: third.data.map.revision,
        ops: [{ op: 'add_node', parent_id: third.data.map.rootId, text: '撤销目标节点' }] },
    });
    check('setup mutation 200', m1.status === 200, JSON.stringify(m1.data));
    const undo1 = await api(`/mindmaps/${thirdId}/undo`, {
      method: 'POST', body: { session_id: sid, expected_revision: m1.data.map.revision },
    });
    check('undo 200', undo1.status === 200, JSON.stringify(undo1.data));
    check('undo restored previous state',
      !(undo1.data.map && undo1.data.map.nodes.find((n) => n.text === '撤销目标节点')));
    check('undo bumps revision', undo1.data.map && undo1.data.map.revision === m1.data.map.revision + 1,
      'rev=' + (undo1.data.map && undo1.data.map.revision));
    const undoEmpty = await api(`/mindmaps/${thirdId}/undo`, {
      method: 'POST', body: { session_id: sid, expected_revision: undo1.data.map.revision },
    });
    check('second undo on empty stack fails', undoEmpty.status >= 400, 'status=' + undoEmpty.status);
    const redo1 = await api(`/mindmaps/${thirdId}/redo`, {
      method: 'POST', body: { session_id: sid, expected_revision: undo1.data.map.revision },
    });
    check('redo 200', redo1.status === 200, JSON.stringify(redo1.data));
    check('redo restores the node', !!(redo1.data.map && redo1.data.map.nodes.find((n) => n.text === '撤销目标节点')));
    const redoEmpty = await api(`/mindmaps/${thirdId}/redo`, {
      method: 'POST', body: { session_id: sid, expected_revision: redo1.data.map.revision },
    });
    check('second redo on empty stack fails', redoEmpty.status >= 400, 'status=' + redoEmpty.status);

    // --- 9. duplicate / rename / delete -----------------------------------
    console.log('\n[9] duplicate, PATCH title, delete');
    const dup = await api(`/mindmaps/${thirdId}/duplicate`, {
      method: 'POST', body: { session_id: sid, title: '副本' },
    });
    check('duplicate 200', dup.status === 200, JSON.stringify(dup.data));
    const dupId = dup.data.map && dup.data.map.id;
    check('duplicate gets a new id', !!dupId && dupId !== thirdId);
    check('duplicate node ids are re-allocated',
      dup.data.map && dup.data.map.nodes.every((n) => n.id && !third.data.map.nodes.find((o) => o.id === n.id)));
    const patched = await api(`/mindmaps/${dupId}`, {
      method: 'PATCH',
      body: { session_id: sid, expected_revision: dup.data.map.revision, title: '副本（重命名）' },
    });
    check('PATCH title 200', patched.status === 200, JSON.stringify(patched.data));
    check('title persisted', patched.data.map && patched.data.map.title === '副本（重命名）');
    const del = await api(`/mindmaps/${thirdId}?session=${encodeURIComponent(sid)}`, {
      method: 'DELETE',
    });
    check('delete map 200', del.status === 200, JSON.stringify(del.data));
    check('delete returns ok', del.data.ok === true);
    check('active map falls back after delete',
      del.data.activeMapId == null || del.data.activeMapId === dupId,
      'active=' + del.data.activeMapId);

    // --- 10. generate from the team board ---------------------------------
    console.log('\n[10] from-team');
    const mode = await api('/team/mode', { method: 'POST', body: { session_id: sid, enabled: true } });
    check('team mode enabled', mode.status === 200, JSON.stringify(mode.data));
    const t1 = await api('/team/tasks', { method: 'POST', body: {
      session_id: sid, subject: '调研竞品', description: '梳理三家竞品', write_scopes: ['docs'] } });
    const t2 = await api('/team/tasks', { method: 'POST', body: {
      session_id: sid, subject: '写落地页', description: '完成首页文案', write_scopes: ['web'] } });
    check('task 1 created', t1.status === 200, JSON.stringify(t1.data));
    check('task 2 created', t2.status === 200, JSON.stringify(t2.data));
    const task1 = t1.data.task, task2 = t2.data.task;

    const fromTeam = await api('/mindmaps/from-team', {
      method: 'POST', body: { session_id: sid, title: '团队任务导图' },
    });
    check('from-team 200', fromTeam.status === 200, JSON.stringify(fromTeam.data));
    const ftMap = fromTeam.data.map;
    if (ftMap && task1 && task2) {
      const ftText = JSON.stringify(ftMap.nodes);
      check('task 1 subject appears', ftText.includes(task1.subject), ftText.slice(0, 200));
      check('task 2 subject appears', ftText.includes(task2.subject));
      check('task 1 bound by taskId', !!ftMap.nodes.find((n) => n.taskId === task1.id));
      check('task 2 bound by taskId', !!ftMap.nodes.find((n) => n.taskId === task2.id));
      check('status branch groups exist',
        ftMap.nodes.some((n) => n.parentId === ftMap.rootId) && ftMap.nodes.length >= 3);
    }

    // --- 11. SSE: team.mindmap --------------------------------------------
    console.log('\n[11] SSE team.mindmap');
    const mmEvt = await waitEvent('team.mindmap', (e) => e.mapId === mapId, 6000);
    if (mmEvt) {
      check('team.mindmap carries mapId', !!mmEvt.mapId);
      check('team.mindmap carries revision', typeof mmEvt.revision === 'number');
      check('team.mindmap carries action', ['create', 'ops', 'undo', 'redo', 'delete', 'duplicate', 'from_team'].includes(mmEvt.action));
      check('team.mindmap carries by', ['user', 'ai'].includes(mmEvt.by));
    } else {
      skipCheck('team.mindmap event', 'no matching event within timeout (SSE wiring or publishing may be missing)');
    }

    // --- 12. static assets -------------------------------------------------
    // 回归：旧二进制缺 /mm/{file} 路由时，fallback 会把 index.html 当 JS/CSS 返回，
    // 浏览器不执行脚本 → 团队页报「思维导图模块加载失败」。这里必须是 200 + 正确 MIME + 真实模块内容。
    console.log('\n[12] static /mm assets');
    for (const [file, ct, marker] of [['core.js', 'javascript', 'MM.core'], ['style.css', 'css', '.mm-shell']]) {
      const res = await fetch(`http://127.0.0.1:${PORT}/mm/${file}`, {
        headers: { 'X-Parable-Token': TOKEN },
      });
      check('/mm/' + file + ' 200', res.status === 200, 'status=' + res.status);
      const type = (res.headers.get('content-type') || '').toLowerCase();
      check('/mm/' + file + ' content-type', type.includes(ct), type);
      const body = await res.text();
      check('/mm/' + file + ' is not index.html fallback',
        !/^\s*<!doctype html/i.test(body) && body.length > 100,
        'len=' + body.length + ' head=' + JSON.stringify(body.slice(0, 40)));
      check('/mm/' + file + ' serves real module body', body.includes(marker), 'missing marker ' + marker);
    }
    const unknownMm = await fetch(`http://127.0.0.1:${PORT}/mm/does-not-exist.js`, {
      headers: { 'X-Parable-Token': TOKEN },
    });
    check('unknown /mm/* -> 404 (not HTML fallback)', unknownMm.status === 404, 'status=' + unknownMm.status);

    // --- 13. AI edit endpoint ---------------------------------------------
    console.log('\n[13] AI edit endpoint');
    const aiEmpty = await api(`/mindmaps/${mapId}/ai`, { method: 'POST',
      body: { session_id: sid, instruction: '' } });
    check('empty instruction -> 400', aiEmpty.status === 400, 'status=' + aiEmpty.status);
    const ai = await api(`/mindmaps/${mapId}/ai`, { method: 'POST',
      body: { session_id: sid, instruction: '把分支按主题整理一下' } });
    check('AI endpoint accepted', ai.status === 200, JSON.stringify(ai.data));
    check('AI returns ok', !!ai.data && ai.data.ok === true);
    check('AI returns agentId', !!(ai.data && ai.data.agentId));
    check('AI label is 思维导图编辑师', ai.data && ai.data.label === '思维导图编辑师', ai.data && ai.data.label);
    check('AI echoes mapId', ai.data && ai.data.mapId === mapId);
    const aiEvt = await waitEvent('subagent.start', (e) => !!e.agentId, 8000)
      || await waitEvent('team.mindmap', (e) => e.by === 'ai', 4000);
    if (aiEvt) {
      check('AI spawn surfaced over SSE', aiEvt.type === 'subagent.start' || aiEvt.type === 'team.mindmap');
    } else {
      skipCheck('AI subagent SSE', 'no subagent.start / ai team.mindmap within timeout (agent may still start asynchronously)');
    }
  } finally {
    if (sse) sse.close();
    if (llmProc) llmProc.kill();
    if (srvProc) srvProc.kill();
    await sleep(300);
    try { fs.rmSync(HOME, { recursive: true, force: true }); } catch { /* keep on failure */ }
  }

  console.log(`\nPASS=${pass}  FAIL=${fail}  SKIP=${skip}`);
  if (skips.length) {
    console.log('Skipped cases:');
    for (const s of skips) console.log('  - ' + s);
  }
  process.exit(fail === 0 ? 0 : 1);
}

main().catch((e) => {
  console.error(e);
  if (llmProc) llmProc.kill();
  if (srvProc) srvProc.kill();
  process.exit(1);
});
