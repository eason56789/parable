/*
 * core.test.mjs — MM.core 契约测试（node:test + assert/strict）
 * 运行：node --test web/mm/core.test.mjs
 */
import { createRequire } from 'node:module';
import test from 'node:test';
import assert from 'node:assert/strict';

const require = createRequire(import.meta.url);
const core = require('./core.js');

/* ------------------------------------------------------------------ */
/*  fixtures                                                           */
/* ------------------------------------------------------------------ */

function blankMap(title) {
  return core.createDraftMap('blank', title || '测试导图');
}

function buildMap() {
  let map = blankMap('测试导图');
  let r = core.applyLocalOps(map, [
    { op: 'add_node', parent_id: map.rootId, text: 'A' },
    { op: 'add_node', parent_id: map.rootId, text: 'B' }
  ]);
  const a = r.created[0].id;
  const b = r.created[1].id;
  r = core.applyLocalOps(r.map, [
    { op: 'add_node', parent_id: a, text: 'A1' },
    { op: 'add_node', parent_id: a, text: 'A2' },
    { op: 'add_node', parent_id: b, text: 'B1' }
  ]);
  return r.map;
}

function apply(map, ops) {
  return core.applyLocalOps(map, ops, { author: { by: 'user', byName: '用户' } });
}

function overlaps(p, q) {
  return p.x < q.x + q.w && q.x < p.x + p.w && p.y < q.y + q.h && q.y < p.y + p.h;
}

function expectNoOverlap(map) {
  const res = core.layoutMap(map);
  const rects = Object.values(res.positions);
  for (let i = 0; i < rects.length; i++) {
    for (let j = i + 1; j < rects.length; j++) {
      assert.ok(!overlaps(rects[i], rects[j]), `layout ${map.layout} 节点矩形重叠`);
    }
  }
  return res;
}

/* ------------------------------------------------------------------ */
/*  常量                                                                */
/* ------------------------------------------------------------------ */

test('常量：枚举与调色板/图标齐全', () => {
  assert.equal(core.LAYOUTS.length, 6);
  assert.deepEqual(core.LAYOUTS, ['right', 'left', 'both', 'org', 'radial', 'fishbone']);
  assert.ok(core.SHAPES.length >= 6);
  assert.ok(core.STATUSES.includes('blocked'));
  assert.ok(core.PRIORITIES.includes('urgent'));
  assert.ok(core.PALETTE.length >= 12);
  for (const c of core.PALETTE) {
    assert.ok(/^#[0-9a-fA-F]{6}$/.test(c.hex), '调色板 hex 格式');
    assert.ok(c.key && c.label);
  }
  assert.ok(core.ICONS.length >= 40);
  const keys = Object.keys(core.TEMPLATES);
  assert.deepEqual(keys, ['blank', 'team', 'project', 'study', 'meeting', 'brainstorm']);
  for (const k of keys) {
    const t = core.TEMPLATES[k];
    assert.ok(typeof t.buildTree === 'function');
    const tree = t.buildTree();
    assert.ok(tree.text);
    assert.ok(Array.isArray(tree.children));
  }
  assert.equal(core.DEFAULT_SETTINGS.nodeWidth, 220);
  assert.ok(core.DEFAULT_THEME.accent);
});

/* ------------------------------------------------------------------ */
/*  normalizeMap                                                       */
/* ------------------------------------------------------------------ */

test('normalizeMap：补全默认字段且不修改入参', () => {
  const raw = {
    id: 'map-1',
    title: ' 原始 ',
    nodes: [{ id: 'n-1', parentId: null, text: '根' }],
    edges: [{ id: 'e-1', source: 'n-1', target: 'n-1', label: 'x' }]
  };
  const snapshot = JSON.stringify(raw);
  const map = core.normalizeMap(raw);

  assert.equal(map.title, ' 原始 ');
  assert.equal(map.nodes.length, 1);
  assert.equal(map.settings.autoLayout, true);
  assert.equal(map.theme.preset, 'paper');
  assert.equal(map.rootId, 'n-1');
  assert.ok(map.edges.length === 1);
  assert.equal(JSON.stringify(raw), snapshot, '入参不得被修改');
});

test('normalizeMap：缺根节点时自动补默认根', () => {
  const map = core.normalizeMap({ nodes: [] });
  assert.ok(map.rootId);
  assert.equal(map.nodes.length, 1);
});

/* ------------------------------------------------------------------ */
/*  查询纯函数                                                          */
/* ------------------------------------------------------------------ */

test('查询：childrenOf / nodeById / pathOf / ancestors / descendants', () => {
  const map = buildMap();
  const root = map.rootId;
  const a = core.childrenOf(map, root)[0].id;
  const a1 = core.childrenOf(map, a)[0].id;

  assert.equal(core.nodeById(map, a).text, 'A');
  assert.equal(core.nodeById(map, 'n-999'), null);
  assert.deepEqual(core.pathOf(map, a1), [root, a, a1]);
  assert.deepEqual(core.ancestorsOf(map, a1), [root, a]);
  assert.deepEqual(core.ancestorsOf(map, root), []);

  const desc = core.descendantsOf(map, a);
  assert.deepEqual(desc.sort(), core.childrenOf(map, a).map((n) => n.id).sort());

  assert.equal(core.isDescendant(map, root, a1), true);
  assert.equal(core.isDescendant(map, a, a), false);
  assert.equal(core.isDescendant(map, a1, a), false);
});

test('查询：canMoveTo 与 siblingIndex', () => {
  const map = buildMap();
  const a = core.childrenOf(map, map.rootId)[0].id;
  const b = core.childrenOf(map, map.rootId)[1].id;
  const a1 = core.childrenOf(map, a)[0].id;

  assert.equal(core.canMoveTo(map, a1, b), true);
  assert.equal(core.canMoveTo(map, a, a1), false);   // 移入后代
  assert.equal(core.canMoveTo(map, a, a), false);    // 移入自己
  assert.equal(core.canMoveTo(map, a, 'n-999'), false);

  assert.equal(core.siblingIndex(map, a), 0);
  assert.equal(core.siblingIndex(map, b), 1);
  assert.equal(core.siblingIndex(map, a1), 0);
  assert.equal(core.siblingIndex(map, 'n-999'), -1);
});

test('查询：treeOf 生成嵌套树', () => {
  const map = buildMap();
  const tree = core.treeOf(map);
  assert.equal(tree.text, '中心主题');
  assert.equal(tree.children.length, 2);
  assert.equal(tree.children[0].children.length, 2);
  assert.ok(tree.children[0].tags instanceof Array);
});

/* ------------------------------------------------------------------ */
/*  Ops：add_node                                                       */
/* ------------------------------------------------------------------ */

test('add_node：默认挂到根，返回 created，order 归一化', () => {
  const map = blankMap();
  const r = apply(map, [{ op: 'add_node', text: '新节点' }]);
  assert.equal(r.created.length, 1);
  const c = r.created[0];
  assert.ok(c.id.startsWith('n-'));
  assert.equal(c.parentId, map.rootId);
  assert.equal(c.index, 0);
  assert.equal(c.text, '新节点');
  assert.equal(r.map.nodes.length, 2);
});

test('add_node：index 插入与兄弟顺序', () => {
  const map = blankMap();
  let r = apply(map, [
    { op: 'add_node', parent_id: map.rootId, text: '一' },
    { op: 'add_node', parent_id: map.rootId, text: '二' }
  ]);
  r = apply(r.map, [{ op: 'add_node', parent_id: map.rootId, text: '插', index: 1 }]);
  const kids = core.childrenOf(r.map, map.rootId);
  assert.deepEqual(kids.map((n) => n.text), ['一', '插', '二']);
  assert.deepEqual(kids.map((n) => n.order), [0, 1, 2]);
});

test('add_node：空文本抛错、重复 id 抛错', () => {
  const map = blankMap();
  assert.throws(() => apply(map, [{ op: 'add_node', text: '   ' }]));
  assert.throws(() => apply(map, [{ op: 'add_node', id: 'n-1', text: '重复' }]));
  assert.throws(() => apply(map, [{ op: 'add_node', parent_id: 'n-999', text: '孤儿' }]));
});

/* ------------------------------------------------------------------ */
/*  Ops：update_node                                                    */
/* ------------------------------------------------------------------ */

test('update_node：字段覆盖与 clear_fields', () => {
  const map = blankMap();
  let r = apply(map, [{ op: 'add_node', text: '待改', note: '备注', tags: ['x'], assignee: '张三' }]);
  const id = r.created[0].id;
  r = apply(r.map, [
    {
      op: 'update_node', node_id: id, text: '改后', status: 'doing', priority: 'high',
      progress: 60, tags: ['y'], clear_fields: ['assignee', 'note']
    }
  ]);
  const n = core.nodeById(r.map, id);
  assert.equal(n.text, '改后');
  assert.equal(n.status, 'doing');
  assert.equal(n.priority, 'high');
  assert.equal(n.progress, 60);
  assert.deepEqual(n.tags, ['y']);
  assert.equal(n.assignee, null);
  assert.equal(n.note, '');
});

test('update_node：空文本抛错、缺失节点抛错', () => {
  const map = blankMap();
  const r = apply(map, [{ op: 'add_node', text: 'x' }]);
  assert.throws(() => apply(r.map, [{ op: 'update_node', node_id: r.created[0].id, text: '' }]));
  assert.throws(() => apply(r.map, [{ op: 'update_node', node_id: 'n-999', text: 'z' }]));
});

/* ------------------------------------------------------------------ */
/*  Ops：delete_node                                                    */
/* ------------------------------------------------------------------ */

test('delete_node：级联删除后代与关联边', () => {
  const map = buildMap();
  const a = core.childrenOf(map, map.rootId)[0].id;
  let r = apply(map, [{ op: 'add_edge', source: a, target: core.childrenOf(map, a)[0].id }]);
  r = apply(r.map, [{ op: 'delete_node', node_id: a, cascade: true }]);
  const remaining = r.map.nodes.map((n) => n.id);
  assert.ok(!remaining.includes(a));
  assert.ok(!remaining.includes(core.childrenOf(map, a)[0].id));
  assert.equal(r.map.edges.length, 0);
});

test('delete_node：cascade=false 提升直接子节点', () => {
  const map = buildMap();
  const a = core.childrenOf(map, map.rootId)[0].id;
  const a1 = core.childrenOf(map, a)[0].id;
  const r = apply(map, [{ op: 'delete_node', node_id: a, cascade: false }]);
  assert.equal(core.nodeById(r.map, a), null);
  const promoted = core.nodeById(r.map, a1);
  assert.ok(promoted);
  assert.equal(promoted.parentId, map.rootId);
});

test('delete_node：删除根节点抛错', () => {
  const map = buildMap();
  assert.throws(() => apply(map, [{ op: 'delete_node', node_id: map.rootId }]));
  assert.throws(() => apply(map, [{ op: 'delete_node', node_id: 'n-999' }]));
});

/* ------------------------------------------------------------------ */
/*  Ops：move_node                                                      */
/* ------------------------------------------------------------------ */

test('move_node：重挂载到新父级并保持顺序', () => {
  const map = buildMap();
  const a = core.childrenOf(map, map.rootId)[0].id;
  const b = core.childrenOf(map, map.rootId)[1].id;
  const a1 = core.childrenOf(map, a)[0].id;
  const r = apply(map, [{ op: 'move_node', node_id: a1, new_parent_id: b }]);
  const moved = core.nodeById(r.map, a1);
  assert.equal(moved.parentId, b);
  assert.ok(core.childrenOf(r.map, b).map((n) => n.id).includes(a1));
});

test('move_node：防环、自移入、缺失父级抛错', () => {
  const map = buildMap();
  const a = core.childrenOf(map, map.rootId)[0].id;
  const a1 = core.childrenOf(map, a)[0].id;
  assert.throws(() => apply(map, [{ op: 'move_node', node_id: a, new_parent_id: a1 }]));
  assert.throws(() => apply(map, [{ op: 'move_node', node_id: a, new_parent_id: a }]));
  assert.throws(() => apply(map, [{ op: 'move_node', node_id: a, new_parent_id: 'n-999' }]));
});

/* ------------------------------------------------------------------ */
/*  Ops：position / edges / map / tree                                  */
/* ------------------------------------------------------------------ */

test('set_position 与 clear_positions', () => {
  const map = blankMap();
  let r = apply(map, [{ op: 'set_position', node_id: map.rootId, x: 12.5, y: -30 }]);
  assert.deepEqual(core.nodeById(r.map, map.rootId).position, { x: 12.5, y: -30 });
  assert.throws(() => apply(map, [{ op: 'set_position', node_id: map.rootId, x: 'abc', y: 1 }]));
  r = apply(r.map, [{ op: 'clear_positions' }]);
  assert.equal(core.nodeById(r.map, map.rootId).position, null);
});

test('add_edge：正常、重复、自连、缺失节点', () => {
  const map = buildMap();
  const ids = map.nodes.map((n) => n.id);
  const s = ids[0], t = ids[2];
  let r = apply(map, [{ op: 'add_edge', source: s, target: t, label: '依赖' }]);
  assert.equal(r.map.edges.length, 1);
  assert.throws(() => apply(r.map, [{ op: 'add_edge', source: s, target: t }]));
  assert.throws(() => apply(r.map, [{ op: 'add_edge', source: s, target: s }]));
  assert.throws(() => apply(r.map, [{ op: 'add_edge', source: 'n-999', target: t }]));
});

test('update_edge / delete_edge：字段与清理', () => {
  const map = buildMap();
  const ids = map.nodes.map((n) => n.id);
  let r = apply(map, [{ op: 'add_edge', source: ids[0], target: ids[2] }]);
  const eid = r.map.edges[0].id;
  r = apply(r.map, [{ op: 'update_edge', edge_id: eid, label: '新标签', kind: 'flow', style: 'dashed' }]);
  const e = r.map.edges[0];
  assert.equal(e.label, '新标签');
  assert.equal(e.kind, 'flow');
  assert.equal(e.style, 'dashed');
  r = apply(r.map, [{ op: 'update_edge', edge_id: eid, clear_fields: ['label'] }]);
  assert.equal(r.map.edges[0].label, '');
  r = apply(r.map, [{ op: 'delete_edge', edge_id: eid }]);
  assert.equal(r.map.edges.length, 0);
  assert.throws(() => apply(r.map, [{ op: 'delete_edge', edge_id: 'e-999' }]));
});

test('update_map：标题/布局/主题/设置，非法布局抛错', () => {
  const map = buildMap();
  let r = apply(map, [{ op: 'update_map', title: '新标题', layout: 'org' }]);
  assert.equal(r.map.title, '新标题');
  assert.equal(r.map.layout, 'org');
  assert.throws(() => apply(map, [{ op: 'update_map', layout: 'nope' }]));
  assert.throws(() => apply(map, [{ op: 'update_map', title: '' }]));
});

test('set_tree：重建树、保留根 id、清空边与位置', () => {
  const map = buildMap();
  apply(map, [{ op: 'add_edge', source: map.nodes[0].id, target: map.nodes[2].id }]);
  const r = apply(map, [
    {
      op: 'set_tree', keep_root: true,
      tree: { text: '新根', children: [{ text: '子项', children: [{ text: '孙项' }] }] }
    }
  ]);
  assert.equal(r.map.rootId, map.rootId);
  assert.equal(r.map.nodes.length, 3);
  assert.equal(r.map.edges.length, 0);
  assert.ok(r.map.nodes.every((n) => n.position == null));
  const ids = r.map.nodes.map((n) => n.id);
  assert.ok(new Set(ids).size === ids.length);
});

test('ops：空批次抛错；失败批次不改原 map（原子性）', () => {
  const map = buildMap();
  const before = JSON.stringify(map);
  assert.throws(() => apply(map, []));
  assert.throws(() => apply(map, [
    { op: 'add_node', text: '合法' },
    { op: 'move_node', node_id: 'n-1', new_parent_id: 'n-999' }
  ]));
  assert.equal(JSON.stringify(map), before);
});

/* ------------------------------------------------------------------ */
/*  布局                                                                */
/* ------------------------------------------------------------------ */

test('布局：6 种布局可见节点矩形互不重叠', () => {
  for (const layout of core.LAYOUTS) {
    const map = buildMap();
    map.layout = layout;
    const res = expectNoOverlap(map);
    assert.ok(res.width >= 0 && res.height >= 0);
    assert.ok(res.bounds && Number.isFinite(res.bounds.width));
    assert.equal(Object.keys(res.positions).length, map.nodes.length);
  }
});

test('布局：折叠节点后代进入 hidden 且不占位置', () => {
  const map = buildMap();
  const a = core.childrenOf(map, map.rootId)[0].id;
  const a1 = core.childrenOf(map, a)[0].id;
  const r = apply(map, [{ op: 'update_node', node_id: a, collapsed: true }]);
  const res = core.layoutMap(r.map);
  assert.ok(res.hidden.includes(a1));
  assert.ok(!(a1 in res.positions));
  assert.equal(Object.keys(res.positions).length, map.nodes.length - res.hidden.length);
});

test('布局：autoLayout=false 时手动 position 优先', () => {
  const map = buildMap();
  map.settings.autoLayout = false;
  let r = apply(map, [{ op: 'set_position', node_id: map.rootId, x: 50, y: 60 }]);
  const res = core.layoutMap(r.map);
  assert.deepEqual({ x: res.positions[map.rootId].x, y: res.positions[map.rootId].y }, { x: 50, y: 60 });
});

test('节点尺寸：多行文本换行行数与高度增长', () => {
  const short = core.estimateNodeSize({ text: '短' }, core.DEFAULT_SETTINGS);
  const long = core.estimateNodeSize({ text: '这是一段比较长的节点文本用来触发自动换行效果看看多行的情况' }, core.DEFAULT_SETTINGS);
  assert.ok(long.lines >= 2);
  assert.ok(long.h > short.h);
  assert.ok(long.w <= core.DEFAULT_SETTINGS.nodeWidth);
  const wrap = core.wrapText('一二三四五六七八九十十一十二十三十四十五', 6);
  assert.ok(wrap.length >= 2);
});

/* ------------------------------------------------------------------ */
/*  连线路径                                                            */
/* ------------------------------------------------------------------ */

test('edgePath：四种线型返回合法 path', () => {
  const a = { x: 0, y: 0, w: 100, h: 40 };
  const b = { x: 200, y: 60, w: 100, h: 40 };
  for (const conn of ['curve', 'elbow', 'straight', 'tapered']) {
    const d = core.edgePath(a, b, conn);
    assert.ok(d.startsWith('M '));
    assert.ok(d.length > 5);
  }
  const cp = core.connectionPath(a, b, 'curve');
  assert.ok(Number.isFinite(cp.labelX));
});

/* ------------------------------------------------------------------ */
/*  导入 / 导出                                                         */
/* ------------------------------------------------------------------ */

test('Markdown：导出与解析往返', () => {
  const map = buildMap();
  const md = core.markdownOf(map);
  assert.ok(md.startsWith('# '));
  const parsed = core.parseMarkdownOutline(md);
  assert.equal(parsed.tree.text, core.nodeById(map, map.rootId).text);
  assert.equal(parsed.tree.children.length, 2);
});

test('parseMarkdownOutline：多种列表标记与缩进', () => {
  const text = [
    '# 根主题',
    '- 甲',
    '  - 甲一',
    '    - 甲一1',
    '* 乙',
    '  1. 乙一',
    '+ 丙',
    '  2. 丙一'
  ].join('\n');
  const parsed = core.parseMarkdownOutline(text);
  assert.equal(parsed.title, '根主题');
  assert.equal(parsed.tree.text, '根主题');
  assert.equal(parsed.tree.children[0].text, '甲');
  assert.equal(parsed.tree.children[0].children[0].text, '甲一');
  assert.equal(parsed.tree.children[0].children[0].children[0].text, '甲一1');
  assert.equal(parsed.tree.children[1].children[0].text, '乙一');
  assert.equal(parsed.tree.children[2].children[0].text, '丙一');
});

test('OPML：导出与解析往返、XML 转义', () => {
  const map = buildMap();
  const opml = core.toOpml(map);
  assert.ok(opml.startsWith('<?xml'));
  const back = core.fromOpml(opml);
  assert.equal(back.tree.text, core.nodeById(map, map.rootId).text);
  assert.equal(back.tree.children.length, 2);

  const special = core.fromOpml(
    '<?xml version="1.0"?><opml version="2.0"><body>' +
    '<outline text="&lt;A&amp;B&gt;"><outline text="子 &quot;项&quot;"/></outline>' +
    '</body></opml>'
  );
  assert.equal(special.tree.text, '<A&B>');
  assert.equal(special.tree.children[0].text, '子 "项"');
});

test('copyBranchMarkdown：子树缩进列表', () => {
  const map = buildMap();
  const a = core.childrenOf(map, map.rootId)[0].id;
  const md = core.copyBranchMarkdown(map, a);
  const lines = md.split('\n');
  assert.equal(lines[0], '- A');
  assert.ok(lines[1].startsWith('  - '));
});

test('outlineText：纯文本大纲非空', () => {
  const map = buildMap();
  const txt = core.outlineText(map);
  assert.ok(txt.includes('A'));
});

/* ------------------------------------------------------------------ */
/*  搜索 / 统计                                                         */
/* ------------------------------------------------------------------ */

test('searchNodes：文本/备注/标签命中与 filters', () => {
  const map = buildMap();
  const a = core.childrenOf(map, map.rootId)[0].id;
  let r = apply(map, [
    { op: 'update_node', node_id: a, note: 'alpha 备注', tags: ['规划'], status: 'done', assignee: '张三', task_id: 'task-1' }
  ]);

  let hit = core.searchNodes(r.map, 'A1');
  assert.equal(hit.ids.length, 1);

  hit = core.searchNodes(r.map, 'alpha');
  assert.equal(hit.hits[0].field, 'note');

  hit = core.searchNodes(r.map, '规划');
  assert.equal(hit.hits[0].field, 'tag');

  hit = core.searchNodes(r.map, '', { status: 'done' });
  assert.equal(hit.ids.length, 1);

  hit = core.searchNodes(r.map, '', { tag: '规划' });
  assert.equal(hit.ids.length, 1);

  hit = core.searchNodes(r.map, '', { assignee: '张三' });
  assert.equal(hit.ids.length, 1);

  hit = core.searchNodes(r.map, '', { taskOnly: true });
  assert.equal(hit.ids.length, 1);
});

test('stats：节点/边/状态/进度/深度/字数', () => {
  const map = buildMap();
  let r = apply(map, [
    { op: 'update_node', node_id: map.nodes[1].id, status: 'done', progress: 100 },
    { op: 'update_node', node_id: map.nodes[2].id, status: 'doing', progress: 50 }
  ]);
  const s = core.stats(r.map);
  assert.equal(s.nodes, 6);
  assert.equal(s.edges, 0);
  assert.equal(s.done, 1);
  assert.equal(s.doing, 1);
  assert.equal(s.maxDepth, 2);
  assert.ok(s.words > 0);
  assert.equal(s.progressAvg, Math.round((100 + 50) / 6));
});

/* ------------------------------------------------------------------ */
/*  活动 / 时间 / id                                                    */
/* ------------------------------------------------------------------ */

test('activityText / fmtTime / uid', () => {
  assert.equal(core.activityText({ byName: '用户', label: '新增节点' }), '用户 新增节点');
  assert.equal(core.activityText({ by: 'ai', label: '改' }), 'ai 改');
  assert.equal(core.fmtTime(0), '');
  const today = core.fmtTime(Date.now());
  assert.match(today, /^\d{2}:\d{2}$/);
  const old = core.fmtTime(new Date(2020, 0, 2, 3, 4).getTime());
  assert.match(old, /^2020-01-02 03:04$/);
  assert.ok(core.uid('n').startsWith('n-'));
  assert.notEqual(core.uid('n'), core.uid('n'));
});
