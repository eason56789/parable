/*
 * Parable 团队思维导图 — core.js（纯函数，无 DOM 依赖）
 * 契约：docs/design/team-mindmap.md 第 2、3、5.1 节。
 * UMD：浏览器挂 window.MM.core；Node 下 module.exports。
 */
(function (root, factory) {
  var api = factory();
  if (typeof module !== 'undefined' && module.exports) module.exports = api;
  if (root) { root.MM = root.MM || {}; root.MM.core = api; }
})(typeof window !== 'undefined' ? window : (typeof globalThis !== 'undefined' ? globalThis : this), function () {
  'use strict';

  /* ------------------------------------------------------------------ */
  /* 常量                                                                */
  /* ------------------------------------------------------------------ */

  var VERSION = '1.0.0';

  var LAYOUTS = ['right', 'left', 'both', 'org', 'radial', 'fishbone'];
  var SHAPES = ['rounded', 'pill', 'rect', 'underline', 'cloud', 'card'];
  var STATUSES = ['none', 'todo', 'doing', 'done', 'blocked'];
  var PRIORITIES = ['none', 'low', 'medium', 'high', 'urgent'];
  var EDGE_KINDS = ['relation', 'dependency', 'flow'];
  var EDGE_STYLES = ['solid', 'dashed', 'dotted'];

  var PALETTE = [
    { key: 'accent', label: '珊瑚橙', hex: '#d97757' },
    { key: 'red', label: '朱红', hex: '#e15a55' },
    { key: 'orange', label: '橙', hex: '#f0913f' },
    { key: 'amber', label: '琥珀', hex: '#d8b13f' },
    { key: 'green', label: '翠绿', hex: '#46bf72' },
    { key: 'teal', label: '青碧', hex: '#42c8c8' },
    { key: 'blue', label: '蓝', hex: '#4099ff' },
    { key: 'indigo', label: '靛蓝', hex: '#7b5ce5' },
    { key: 'purple', label: '紫', hex: '#9b6ddb' },
    { key: 'pink', label: '粉', hex: '#e57fb2' },
    { key: 'brown', label: '棕', hex: '#8a6a4f' },
    { key: 'gray', label: '灰', hex: '#8a8880' },
    { key: 'slate', label: '岩灰', hex: '#5f5e58' },
    { key: 'mint', label: '薄荷', hex: '#7fd6b0' }
  ];

  var ICONS = [
    '☀️', '🌙', '📌', '✅', '❌', '📝', '💡', '🎯', '📊', '🔍',
    '🚀', '⚡', '🔥', '🎨', '💰', '🏠', '📱', '💻', '📚', '✈️',
    '🚗', '🍕', '🏥', '🌱', '⭐', '❤️', '🎁', '🔑', '👥', '🏷️',
    '📅', '📎', '🔗', '🔒', '📥', '📤', '📁', '📂', '⚙️', '🛠️',
    '🔔', '📧', '🌐', '🏆', '📈', '🧩', '📦', '👤', '🤝', '🗂️'
  ];

  var DEFAULT_THEME = {
    preset: 'paper',
    accent: '#d97757',
    background: '#faf9f5',
    nodeFill: '#ffffff',
    textColor: '#141413',
    lineColor: '#8a8880',
    font: 'sans',
    scale: 1.0,
    shadows: true,
    rounded: true
  };

  var DEFAULT_SETTINGS = {
    autoLayout: true,
    connection: 'curve',
    grid: 'dots',
    snap: false,
    showMinimap: true,
    showOutline: false,
    showNotes: true,
    compact: false,
    nodeWidth: 220
  };

  var THEME_PRESETS = {
    paper: DEFAULT_THEME,
    ocean: { preset: 'ocean', accent: '#4099ff', background: '#f2f7ff', nodeFill: '#ffffff', textColor: '#16233a', lineColor: '#8aa6c9', font: 'sans', scale: 1.0, shadows: true, rounded: true },
    forest: { preset: 'forest', accent: '#46bf72', background: '#f2f8f3', nodeFill: '#ffffff', textColor: '#16301f', lineColor: '#86b096', font: 'sans', scale: 1.0, shadows: true, rounded: true },
    sunset: { preset: 'sunset', accent: '#f0913f', background: '#fdf6f0', nodeFill: '#ffffff', textColor: '#3a2416', lineColor: '#c9a186', font: 'serif', scale: 1.0, shadows: true, rounded: true },
    mono: { preset: 'mono', accent: '#5f5e58', background: '#f5f4ed', nodeFill: '#ffffff', textColor: '#141413', lineColor: '#8a8880', font: 'sans', scale: 1.0, shadows: false, rounded: true },
    night: { preset: 'night', accent: '#e8896b', background: '#262624', nodeFill: '#30302e', textColor: '#faf9f5', lineColor: '#9c9a92', font: 'sans', scale: 1.0, shadows: true, rounded: true }
  };

  /* ------------------------------------------------------------------ */
  /* 模板（中文树，与 Rust 模板语义一致）                                  */
  /* ------------------------------------------------------------------ */

  var TEMPLATES = {
    blank: {
      key: 'blank',
      title: '空白导图',
      description: '从一个空白主题开始。',
      buildTree: function () {
        return { text: '中心主题', children: [] };
      }
    },
    team: {
      key: 'team',
      title: '团队协作',
      description: '梳理团队任务分工、成员与协作机制。',
      buildTree: function () {
        return {
          text: '团队协作',
          children: [
            { text: '待认领', status: 'todo', children: [] },
            { text: '可开始', status: 'todo', children: [] },
            { text: '进行中', status: 'doing', children: [] },
            { text: '已完成', status: 'done', children: [] },
            { text: '成员分工', children: [
              { text: '负责人', tags: ['分工'] },
              { text: '协作成员', tags: ['分工'] }
            ] },
            { text: '沟通机制', children: [
              { text: '例会节奏' },
              { text: '文档沉淀' }
            ] },
            { text: '里程碑', children: [] }
          ]
        };
      }
    },
    project: {
      key: 'project',
      title: '项目规划',
      description: '目标、任务拆解、计划、风险与验收。',
      buildTree: function () {
        return {
          text: '项目规划',
          children: [
            { text: '目标与范围', children: [
              { text: '核心目标' },
              { text: '不在范围内' }
            ] },
            { text: '任务拆解', children: [
              { text: '任务一' },
              { text: '任务二' },
              { text: '任务三' }
            ] },
            { text: '时间计划', children: [
              { text: '排期' },
              { text: '关键节点' }
            ] },
            { text: '资源与风险', children: [
              { text: '人力与预算' },
              { text: '风险应对' }
            ] },
            { text: '验收标准', children: [] }
          ]
        };
      }
    },
    study: {
      key: 'study',
      title: '学习计划',
      description: '学习目标、知识模块、复习与检验。',
      buildTree: function () {
        return {
          text: '学习计划',
          children: [
            { text: '学习目标', children: [] },
            { text: '知识模块', children: [
              { text: '模块一' },
              { text: '模块二' }
            ] },
            { text: '复习安排', children: [
              { text: '周期复习' },
              { text: '错题回顾' }
            ] },
            { text: '练习与检验', children: [] },
            { text: '资料来源', children: [] }
          ]
        };
      }
    },
    meeting: {
      key: 'meeting',
      title: '会议纪要',
      description: '议题、结论、待办与责任人。',
      buildTree: function () {
        return {
          text: '会议纪要',
          children: [
            { text: '议题', children: [] },
            { text: '结论', children: [] },
            { text: '待办事项', children: [
              { text: '事项一', status: 'todo' },
              { text: '事项二', status: 'todo' }
            ] },
            { text: '责任人', children: [] },
            { text: '下次安排', children: [] }
          ]
        };
      }
    },
    brainstorm: {
      key: 'brainstorm',
      title: '头脑风暴',
      description: '发散想法、备选方案与待验证假设。',
      buildTree: function () {
        return {
          text: '头脑风暴',
          children: [
            { text: '想法 A', children: [] },
            { text: '想法 B', children: [] },
            { text: '想法 C', children: [] },
            { text: '备选方案', children: [] },
            { text: '待验证假设', children: [] },
            { text: '下一步', children: [] }
          ]
        };
      }
    }
  };

  var MAX_NODES = 512;
  var MAX_EDGES = 512;

  /* ------------------------------------------------------------------ */
  /* 基础工具                                                            */
  /* ------------------------------------------------------------------ */

  function isObj(v) { return v && typeof v === 'object' && !Array.isArray(v); }

  function deepClone(v) {
    if (v == null) return v;
    if (typeof structuredClone === 'function') return structuredClone(v);
    return JSON.parse(JSON.stringify(v));
  }

  function clamp(n, lo, hi) { return Math.min(hi, Math.max(lo, n)); }

  function nowTs() { return Date.now ? Date.now() : 0; }

  function uid(prefix) {
    var p = prefix || 'id';
    var rand = Math.random().toString(36).slice(2, 8);
    return p + '-' + Date.now().toString(36) + rand;
  }

  function escXml(s) {
    return String(s == null ? '' : s)
      .replace(/&/g, '&amp;')
      .replace(/</g, '&lt;')
      .replace(/>/g, '&gt;')
      .replace(/"/g, '&quot;')
      .replace(/'/g, '&apos;');
  }

  function unescXml(s) {
    return String(s == null ? '' : s)
      .replace(/&apos;/g, "'")
      .replace(/&quot;/g, '"')
      .replace(/&lt;/g, '<')
      .replace(/&gt;/g, '>')
      .replace(/&amp;/g, '&');
  }

  /** 只允许 http/https/mailto 链接，挡住 javascript:/data: 等危险协议。 */
  function safeLink(v) {
    if (v == null) return null;
    var s = String(v).trim();
    if (!s) return null;
    return /^(https?:\/\/|mailto:)/i.test(s) ? s : null;
  }

  function listContains(list, v) { return list.indexOf(v) >= 0; }

  /* ------------------------------------------------------------------ */
  /* 默认值与 normalize                                                  */
  /* ------------------------------------------------------------------ */

  function defaultNode(partial) {
    partial = partial || {};
    return {
      id: partial.id || '',
      parentId: partial.parentId == null ? null : partial.parentId,
      text: partial.text == null ? '' : String(partial.text),
      note: partial.note == null ? '' : String(partial.note),
      order: typeof partial.order === 'number' ? partial.order : 0,
      icon: partial.icon == null ? '' : String(partial.icon),
      color: partial.color == null ? '' : String(partial.color),
      textColor: partial.textColor == null ? null : partial.textColor,
      shape: listContains(SHAPES, partial.shape) ? partial.shape : 'rounded',
      status: listContains(STATUSES, partial.status) ? partial.status : 'none',
      priority: listContains(PRIORITIES, partial.priority) ? partial.priority : 'none',
      progress: clamp(typeof partial.progress === 'number' ? partial.progress : 0, 0, 100),
      collapsed: !!partial.collapsed,
      tags: Array.isArray(partial.tags) ? partial.tags.slice() : [],
      assignee: partial.assignee == null ? null : partial.assignee,
      taskId: partial.taskId == null ? null : partial.taskId,
      link: safeLink(partial.link),
      position: isObj(partial.position) && isFinite(Number(partial.position.x)) && isFinite(Number(partial.position.y))
        ? { x: Number(partial.position.x), y: Number(partial.position.y) }
        : null,
      createdBy: partial.createdBy || 'user',
      updatedAt: partial.updatedAt || 0
    };
  }

  function defaultEdge(partial) {
    partial = partial || {};
    return {
      id: partial.id || '',
      source: partial.source == null ? '' : partial.source,
      target: partial.target == null ? '' : partial.target,
      label: partial.label == null ? '' : String(partial.label),
      kind: listContains(EDGE_KINDS, partial.kind) ? partial.kind : 'relation',
      style: listContains(EDGE_STYLES, partial.style) ? partial.style : 'solid',
      color: partial.color == null ? null : partial.color,
      arrowStart: !!partial.arrowStart,
      arrowEnd: partial.arrowEnd == null ? true : !!partial.arrowEnd,
      createdBy: partial.createdBy || 'user',
      updatedAt: partial.updatedAt || 0
    };
  }

  function normalizeTheme(raw) {
    var t = {};
    var keys = Object.keys(DEFAULT_THEME);
    for (var i = 0; i < keys.length; i++) t[keys[i]] = DEFAULT_THEME[keys[i]];
    if (isObj(raw)) {
      for (var k in raw) { if (Object.prototype.hasOwnProperty.call(raw, k)) t[k] = raw[k]; }
    }
    return t;
  }

  function normalizeSettings(raw) {
    var s = {};
    var keys = Object.keys(DEFAULT_SETTINGS);
    for (var i = 0; i < keys.length; i++) s[keys[i]] = DEFAULT_SETTINGS[keys[i]];
    if (isObj(raw)) {
      for (var k2 in raw) { if (Object.prototype.hasOwnProperty.call(raw, k2)) s[k2] = raw[k2]; }
    }
    return s;
  }

  /**
   * 补全默认字段，返回新对象，不修改入参。
   */
  function normalizeMap(raw) {
    raw = raw || {};
    var nodes = [];
    var edges = [];
    var rawNodes = Array.isArray(raw.nodes) ? raw.nodes : [];
    var rawEdges = Array.isArray(raw.edges) ? raw.edges : [];

    for (var i = 0; i < rawNodes.length; i++) {
      var n = defaultNode(rawNodes[i]);
      if (n.id) nodes.push(n);
    }
    for (var j = 0; j < rawEdges.length; j++) {
      var e = defaultEdge(rawEdges[j]);
      if (e.id && e.source && e.target) edges.push(e);
    }

    var rootId = raw.rootId || null;
    var root = rootId && nodeById({ nodes: nodes }, rootId);
    if (!root) {
      var existingRoots = nodes.filter(function (x) { return x.parentId == null; });
      root = existingRoots[0] || null;
      rootId = root ? root.id : null;
    }

    // 没有根节点时补一个默认根
    if (!root) {
      var rootId2 = raw.id ? raw.id + '-root' : 'n-1';
      root = defaultNode({ id: rootId2, parentId: null, text: '中心主题' });
      nodes.push(root);
      rootId = rootId2;
    }

    var map = {
      id: raw.id || uid('map'),
      revision: typeof raw.revision === 'number' ? raw.revision : 1,
      title: raw.title == null ? '未命名导图' : String(raw.title),
      description: raw.description == null ? '' : String(raw.description),
      rootId: rootId,
      nodes: nodes,
      edges: edges,
      layout: listContains(LAYOUTS, raw.layout) ? raw.layout : 'right',
      theme: normalizeTheme(raw.theme),
      settings: normalizeSettings(raw.settings),
      activity: Array.isArray(raw.activity) ? raw.activity.slice() : [],
      undoStack: Array.isArray(raw.undoStack) ? raw.undoStack.slice() : [],
      redoStack: Array.isArray(raw.redoStack) ? raw.redoStack.slice() : [],
      createdAt: raw.createdAt || 0,
      updatedAt: raw.updatedAt || 0,
      createdBy: raw.createdBy || 'user',
      updatedBy: raw.updatedBy || 'user'
    };
    normalizeOrder(map);
    return map;
  }

  /* ------------------------------------------------------------------ */
  /* 查询纯函数                                                          */
  /* ------------------------------------------------------------------ */

  function nodeById(map, id) {
    if (!map || !id) return null;
    var nodes = map.nodes || [];
    for (var i = 0; i < nodes.length; i++) {
      if (nodes[i].id === id) return nodes[i];
    }
    return null;
  }

  function childrenOf(map, parentId) {
    var nodes = map.nodes || [];
    var out = [];
    for (var i = 0; i < nodes.length; i++) {
      if (nodes[i].parentId === parentId) out.push(nodes[i]);
    }
    out.sort(function (a, b) { return a.order - b.order; });
    return out;
  }

  function siblingsOf(map, node) {
    if (!node) return [];
    return node.parentId == null ? [] : childrenOf(map, node.parentId);
  }

  function siblingIndex(map, nodeId) {
    var node = nodeById(map, nodeId);
    if (!node) return -1;
    var sibs = siblingsOf(map, node);
    for (var i = 0; i < sibs.length; i++) if (sibs[i].id === nodeId) return i;
    return -1;
  }

  function pathOf(map, id) {
    var path = [];
    var cur = nodeById(map, id);
    var guard = 0;
    while (cur && guard < 10000) {
      path.unshift(cur.id);
      if (cur.parentId == null) break;
      cur = nodeById(map, cur.parentId);
      guard++;
    }
    return path;
  }

  function ancestorsOf(map, id) {
    var path = pathOf(map, id);
    return path.slice(0, -1);
  }

  function descendantsOf(map, id) {
    var out = [];
    var queue = [id];
    var guard = 0;
    while (queue.length && guard < 100000) {
      var cur = queue.shift();
      var kids = childrenOf(map, cur);
      for (var i = 0; i < kids.length; i++) {
        out.push(kids[i].id);
        queue.push(kids[i].id);
      }
      guard++;
    }
    return out;
  }

  function isDescendant(map, ancestorId, nodeId) {
    if (!ancestorId || !nodeId || ancestorId === nodeId) return false;
    var anc = ancestorsOf(map, nodeId);
    return anc.indexOf(ancestorId) >= 0;
  }

  function canMoveTo(map, nodeId, newParentId) {
    var node = nodeById(map, nodeId);
    if (!node) return false;
    if (newParentId == null) return false;
    if (nodeId === newParentId) return false;
    var target = nodeById(map, newParentId);
    if (!target) return false;
    // 不能移入自己的后代，避免成环
    if (isDescendant(map, nodeId, newParentId)) return false;
    return true;
  }

  function treeOf(map, parentId) {
    var rootId = parentId == null ? map.rootId : parentId;
    function build(node) {
      var kids = childrenOf(map, node.id).map(build);
      var copy = {
        id: node.id,
        parentId: node.parentId,
        text: node.text,
        note: node.note,
        order: node.order,
        icon: node.icon,
        color: node.color,
        textColor: node.textColor,
        shape: node.shape,
        status: node.status,
        priority: node.priority,
        progress: node.progress,
        collapsed: node.collapsed,
        tags: node.tags.slice(),
        assignee: node.assignee,
        taskId: node.taskId,
        link: node.link,
        position: node.position ? { x: node.position.x, y: node.position.y } : null,
        children: kids
      };
      return copy;
    }
    var root = nodeById(map, rootId);
    return root ? build(root) : null;
  }

  /* ------------------------------------------------------------------ */
  /* 顺序归一化                                                          */
  /* ------------------------------------------------------------------ */

  function normalizeOrder(map) {
    var byParent = {};
    var nodes = map.nodes || [];
    for (var i = 0; i < nodes.length; i++) {
      var pid = nodes[i].parentId == null ? '__root__' : nodes[i].parentId;
      (byParent[pid] = byParent[pid] || []).push(nodes[i]);
    }
    for (var k in byParent) {
      var arr = byParent[k];
      arr.sort(function (a, b) { return (a.order || 0) - (b.order || 0); });
      for (var j = 0; j < arr.length; j++) arr[j].order = j;
    }
  }

  /* ------------------------------------------------------------------ */
  /* 本地 ops 引擎（applyLocalOps）                                       */
  /* ------------------------------------------------------------------ */

  function nextIdNumber(nodes, prefix) {
    var max = 0;
    var re = new RegExp('^' + prefix + '-(\\d+)$');
    for (var i = 0; i < nodes.length; i++) {
      var m = re.exec(nodes[i].id);
      if (m) max = Math.max(max, parseInt(m[1], 10));
    }
    return max + 1;
  }

  function buildTreeFromInput(input, idCounter, keepRootId) {
    // 返回 { nodes: [...], rootId }；input 为 TreeNodeInput
    var nodes = [];
    var n = { next: idCounter.next };
    function add(input, parentId, order) {
      if (!input || typeof input.text !== 'string' || input.text.trim() === '') {
        throw new Error('tree node text must not be empty');
      }
      var id = keepRootId && parentId == null ? keepRootId : 'n-' + n.next++;
      var node = defaultNode({
        id: id,
        parentId: parentId,
        text: input.text.trim(),
        note: input.note || '',
        icon: input.icon || '',
        color: input.color || '',
        status: input.status,
        priority: input.priority,
        progress: typeof input.progress === 'number' ? input.progress : 0,
        tags: Array.isArray(input.tags) ? input.tags.slice() : [],
        order: order
      });
      nodes.push(node);
      var kids = Array.isArray(input.children) ? input.children : [];
      for (var i = 0; i < kids.length; i++) add(kids[i], id, i);
      return id;
    }
    var rootId = add(input, null, 0);
    return { nodes: nodes, rootId: rootId, next: n.next };
  }

  /**
   * 在 clone 上批量应用 ops；任一失败则抛出 Error，原 map 不被修改。
   * 返回 { map, created, applied }。
   */
  function applyLocalOps(map, ops, ctx) {
    ctx = ctx || {};
    if (!Array.isArray(ops) || ops.length === 0) throw new Error('ops must not be empty');

    var draft = normalizeMap(deepClone(map));
    var created = [];
    var author = ctx.author || { by: 'user', byName: '用户' };
    var now = typeof ctx.now === 'number' ? ctx.now : nowTs();

    var nodeSeq = ctx.nextNodeNumber || nextIdNumber(draft.nodes, 'n');
    var edgeSeq = ctx.nextEdgeNumber || nextIdNumber(draft.edges, 'e');

    function freshNodeId() {
      var id = 'n-' + nodeSeq++;
      while (nodeById(draft, id)) id = 'n-' + nodeSeq++;
      return id;
    }
    function freshEdgeId() {
      var id = 'e-' + edgeSeq++;
      while (draft.edges.some(function (e) { return e.id === id; })) id = 'e-' + edgeSeq++;
      return id;
    }

    function requireNode(id) {
      var n = nodeById(draft, id);
      if (!n) throw new Error('node not found: ' + id);
      return n;
    }

    function applyOp(op) {
      if (!op || typeof op.op !== 'string') throw new Error('invalid op');
      switch (op.op) {
        case 'add_node': opAddNode(op); break;
        case 'update_node': opUpdateNode(op); break;
        case 'delete_node': opDeleteNode(op); break;
        case 'move_node': opMoveNode(op); break;
        case 'set_position': opSetPosition(op); break;
        case 'clear_positions': opClearPositions(); break;
        case 'add_edge': opAddEdge(op); break;
        case 'update_edge': opUpdateEdge(op); break;
        case 'delete_edge': opDeleteEdge(op); break;
        case 'update_map': opUpdateMap(op); break;
        case 'set_tree': opSetTree(op); break;
        default: throw new Error('unknown op: ' + op.op);
      }
    }

    function opAddNode(op) {
      var parentId = op.parent_id == null ? draft.rootId : op.parent_id;
      var parent = requireNode(parentId);
      var text = String(op.text == null ? '' : op.text).trim();
      if (!text) throw new Error('node text must not be empty');
      if (draft.nodes.length >= MAX_NODES) throw new Error('node limit reached (' + MAX_NODES + ')');

      var id = op.id || freshNodeId();
      if (nodeById(draft, id)) throw new Error('duplicate node id: ' + id);

      var siblings = childrenOf(draft, parentId);
      var index = op.index == null ? siblings.length : clamp(op.index, 0, siblings.length);

      var node = defaultNode({
        id: id,
        parentId: parentId,
        text: text,
        note: op.note || '',
        icon: op.icon || '',
        color: op.color || '',
        status: op.status,
        priority: op.priority,
        progress: typeof op.progress === 'number' ? op.progress : 0,
        tags: Array.isArray(op.tags) ? op.tags.slice() : [],
        assignee: op.assignee == null ? null : op.assignee,
        taskId: op.task_id == null ? null : op.task_id,
        link: op.link == null ? null : op.link,
        shape: op.shape,
        collapsed: !!op.collapsed,
        createdBy: author.by,
        updatedAt: now
      });

      // 插入到兄弟序列
      siblings.splice(index, 0, node);
      siblings.forEach(function (s, i) { s.order = i; });
      draft.nodes.push(node);
      created.push({ id: id, parentId: parentId, index: index, text: text });
    }

    function opUpdateNode(op) {
      var node = requireNode(op.node_id);
      var clear = Array.isArray(op.clear_fields) ? op.clear_fields : [];

      if (clear.indexOf('assignee') >= 0) node.assignee = null;
      if (clear.indexOf('task_id') >= 0) node.taskId = null;
      if (clear.indexOf('link') >= 0) node.link = null;
      if (clear.indexOf('text_color') >= 0) node.textColor = null;
      if (clear.indexOf('color') >= 0) node.color = '';
      if (clear.indexOf('icon') >= 0) node.icon = '';
      if (clear.indexOf('note') >= 0) node.note = '';

      if (op.text !== undefined) {
        var t = String(op.text).trim();
        if (!t) throw new Error('node text must not be empty');
        node.text = t;
      }
      if (op.note !== undefined) node.note = String(op.note == null ? '' : op.note);
      if (op.icon !== undefined) node.icon = String(op.icon == null ? '' : op.icon);
      if (op.color !== undefined) node.color = String(op.color == null ? '' : op.color);
      if (op.text_color !== undefined) node.textColor = op.text_color == null ? null : op.text_color;
      if (op.shape !== undefined) node.shape = listContains(SHAPES, op.shape) ? op.shape : 'rounded';
      if (op.status !== undefined) node.status = listContains(STATUSES, op.status) ? op.status : 'none';
      if (op.priority !== undefined) node.priority = listContains(PRIORITIES, op.priority) ? op.priority : 'none';
      if (op.progress !== undefined) node.progress = clamp(Number(op.progress) || 0, 0, 100);
      if (op.collapsed !== undefined) node.collapsed = !!op.collapsed;
      if (op.tags !== undefined) node.tags = Array.isArray(op.tags) ? op.tags.slice() : [];
      if (op.assignee !== undefined) node.assignee = op.assignee == null ? null : op.assignee;
      if (op.task_id !== undefined) node.taskId = op.task_id == null ? null : op.task_id;
      if (op.link !== undefined) node.link = op.link == null ? null : op.link;
      node.updatedAt = now;
    }

    function opDeleteNode(op) {
      var node = requireNode(op.node_id);
      if (node.parentId == null) throw new Error('cannot delete root node');
      var cascade = op.cascade == null ? true : !!op.cascade;

      var victimIds = [node.id];
      var descendants = descendantsOf(draft, node.id);

      if (cascade) {
        victimIds = victimIds.concat(descendants);
        // 删除触及被删节点的边
        draft.edges = draft.edges.filter(function (e) {
          return victimIds.indexOf(e.source) < 0 && victimIds.indexOf(e.target) < 0;
        });
        draft.nodes = draft.nodes.filter(function (n) { return victimIds.indexOf(n.id) < 0; });
      } else {
        // 直接子节点提升到被删节点的父级同一位置
        var parentId = node.parentId;
        var index = siblingIndex(draft, node.id);
        var kids = childrenOf(draft, node.id);
        var promoted = kids.map(function (k) { return k.id; });
        // 被删节点到其子节点的边移除
        draft.edges = draft.edges.filter(function (e) {
          return e.source !== node.id && e.target !== node.id;
        });
        draft.nodes = draft.nodes.filter(function (n) { return n.id !== node.id; });
        var siblings = parentId == null ? [] : childrenOf(draft, parentId);
        promoted.forEach(function (pid, i) {
          var p = nodeById(draft, pid);
          if (p) {
            p.parentId = parentId;
            siblings.splice(index + i, 0, p);
          }
        });
        siblings.forEach(function (s, i) { s.order = i; });
      }
      normalizeOrder(draft);
    }

    function opMoveNode(op) {
      var node = requireNode(op.node_id);
      if (op.new_parent_id == null) throw new Error('new parent id is required');
      if (!canMoveTo(draft, node.id, op.new_parent_id)) {
        throw new Error('cannot move node into its own descendant or invalid parent');
      }
      var newParent = requireNode(op.new_parent_id);

      // 从旧父级移除
      var oldSibs = node.parentId == null ? [] : childrenOf(draft, node.parentId);
      oldSibs = oldSibs.filter(function (s) { return s.id !== node.id; });
      oldSibs.forEach(function (s, i) { s.order = i; });

      node.parentId = newParent.id;
      var newSibs = childrenOf(draft, newParent.id);
      var index = op.index == null ? newSibs.length : clamp(op.index, 0, newSibs.length);
      newSibs.splice(index, 0, node);
      newSibs.forEach(function (s, i) { s.order = i; });
      normalizeOrder(draft);
    }

    function opSetPosition(op) {
      var node = requireNode(op.node_id);
      if (typeof op.x !== 'number' || typeof op.y !== 'number' || !isFinite(op.x) || !isFinite(op.y)) {
        throw new Error('position x/y must be finite numbers');
      }
      node.position = { x: op.x, y: op.y };
      node.updatedAt = now;
    }

    function opClearPositions() {
      draft.nodes.forEach(function (n) { n.position = null; });
    }

    function opAddEdge(op) {
      if (!op.source || !op.target) throw new Error('edge source/target are required');
      if (op.source === op.target) throw new Error('edge source and target must differ');
      requireNode(op.source);
      requireNode(op.target);
      if (draft.edges.length >= MAX_EDGES) throw new Error('edge limit reached (' + MAX_EDGES + ')');

      var dup = draft.edges.some(function (e) { return e.source === op.source && e.target === op.target; });
      if (dup) throw new Error('edge already exists');

      var id = op.id || freshEdgeId();
      if (draft.edges.some(function (e) { return e.id === id; })) throw new Error('duplicate edge id: ' + id);

      draft.edges.push(defaultEdge({
        id: id,
        source: op.source,
        target: op.target,
        label: op.label || '',
        kind: op.kind,
        style: op.style,
        color: op.color == null ? null : op.color,
        arrowStart: !!op.arrow_start,
        arrowEnd: op.arrow_end == null ? true : !!op.arrow_end,
        createdBy: author.by,
        updatedAt: now
      }));
    }

    function opUpdateEdge(op) {
      var edge = draft.edges.find(function (e) { return e.id === op.edge_id; });
      if (!edge) throw new Error('edge not found: ' + op.edge_id);
      var clear = Array.isArray(op.clear_fields) ? op.clear_fields : [];
      if (clear.indexOf('color') >= 0) edge.color = null;
      if (clear.indexOf('label') >= 0) edge.label = '';
      if (op.label !== undefined) edge.label = String(op.label == null ? '' : op.label);
      if (op.kind !== undefined) edge.kind = listContains(EDGE_KINDS, op.kind) ? op.kind : 'relation';
      if (op.style !== undefined) edge.style = listContains(EDGE_STYLES, op.style) ? op.style : 'solid';
      if (op.color !== undefined) edge.color = op.color == null ? null : op.color;
      if (op.arrow_start !== undefined) edge.arrowStart = !!op.arrow_start;
      if (op.arrow_end !== undefined) edge.arrowEnd = !!op.arrow_end;
      edge.updatedAt = now;
    }

    function opDeleteEdge(op) {
      var before = draft.edges.length;
      draft.edges = draft.edges.filter(function (e) { return e.id !== op.edge_id; });
      if (draft.edges.length === before) throw new Error('edge not found: ' + op.edge_id);
    }

    function opUpdateMap(op) {
      if (op.title !== undefined) {
        var t = String(op.title).trim().slice(0, 120);
        if (!t) throw new Error('map title must not be empty');
        draft.title = t;
      }
      if (op.description !== undefined) draft.description = String(op.description == null ? '' : op.description);
      if (op.layout !== undefined) {
        if (!listContains(LAYOUTS, op.layout)) throw new Error('invalid layout: ' + op.layout);
        draft.layout = op.layout;
      }
      if (isObj(op.theme)) draft.theme = normalizeTheme(op.theme);
      if (isObj(op.settings)) draft.settings = normalizeSettings(op.settings);
    }

    function opSetTree(op) {
      if (!isObj(op.tree)) throw new Error('set_tree requires a tree');
      var keepRoot = op.keep_root == null ? true : !!op.keep_root;
      var keepRootId = keepRoot ? draft.rootId : null;
      var built = buildTreeFromInput(op.tree, { next: nodeSeq }, keepRootId);
      nodeSeq = built.next;
      draft.nodes = built.nodes;
      draft.rootId = built.rootId;
      draft.edges = []; // 清空旧边
      draft.nodes.forEach(function (n) { n.position = null; }); // 清空旧 position
      normalizeOrder(draft);
    }

    for (var i = 0; i < ops.length; i++) applyOp(ops[i]);

    draft.revision = draft.revision + 1;
    draft.updatedAt = now;
    return { map: draft, created: created, applied: ops.length };
  }

  /* ------------------------------------------------------------------ */
  /* 节点尺寸与文本换行                                                   */
  /* ------------------------------------------------------------------ */

  function wrapText(text, maxChars) {
    text = String(text == null ? '' : text);
    var max = maxChars && maxChars > 0 ? maxChars : 20;
    var out = [];
    var parts = text.split('\n');
    for (var p = 0; p < parts.length; p++) {
      var raw = parts[p];
      if (raw === '') { out.push(''); continue; }
      var cur = '';
      var curLen = 0;
      for (var i = 0; i < raw.length; i++) {
        var ch = raw[i];
        var cw = /[\u2e80-\u9fff\u3000-\u303f\uff00-\uffef]/.test(ch) ? 1 : 0.55;
        if (curLen + cw > max && cur) {
          out.push(cur);
          cur = ch;
          curLen = cw;
        } else {
          cur += ch;
          curLen += cw;
        }
      }
      if (cur) out.push(cur);
    }
    return out;
  }

  function visualUnits(s) {
    var u = 0;
    for (var i = 0; i < s.length; i++) {
      u += /[\u2e80-\u9fff\u3000-\u303f\uff00-\uffef]/.test(s[i]) ? 1 : 0.55;
    }
    return u;
  }

  function estimateNodeSize(node, settings) {
    var maxW = (settings && settings.nodeWidth) || DEFAULT_SETTINGS.nodeWidth;
    var text = node && node.text ? String(node.text) : '';
    var maxUnits = Math.max(6, Math.floor(maxW / 14));
    var rawLines = text.split('\n');
    var wrapped = [];
    for (var r = 0; r < rawLines.length; r++) {
      wrapText(rawLines[r], maxUnits).forEach(function (l) { wrapped.push(l); });
    }
    if (wrapped.length === 0) wrapped.push('');
    var maxLine = 0;
    for (var i = 0; i < wrapped.length; i++) maxLine = Math.max(maxLine, visualUnits(wrapped[i]));
    // 24px 是水平 padding + 边框，再加 10px 余量：中文字符实际行宽略大于 14px，
    // 卡得太紧会在恰好一整行时把最后一个字挤到下一行（竖排换行）。
    var w = Math.min(maxW, Math.max(64, Math.ceil(maxLine * 14) + 34));
    var h = 20 + wrapped.length * 20 + (node && node.note ? 6 : 0);
    return { w: w, h: h, lines: wrapped.length };
  }

  function nodeSize(node, settings) { return estimateNodeSize(node, settings); }

  /* ------------------------------------------------------------------ */
  /* 布局算法                                                            */
  /* ------------------------------------------------------------------ */

  var H_GAP = 64;
  var V_GAP = 24;
  var ROW_GAP = 36;
  var COL_GAP = 64;
  var RADIAL_R1 = 340;

  function visibleSet(map) {
    // 返回 { hidden: Set, visible: id[] }；折叠节点的后代全部隐藏
    var hidden = {};
    var rootId = map.rootId;
    function walk(id, collapsed) {
      var node = nodeById(map, id);
      if (!node) return;
      if (collapsed) { hidden[id] = true; return; }
      var kids = childrenOf(map, id);
      kids.forEach(function (k) { walk(k.id, node.collapsed); });
    }
    walk(rootId, false);
    var visible = map.nodes.filter(function (n) { return !hidden[n.id]; }).map(function (n) { return n.id; });
    return { hidden: hidden, visible: visible };
  }

  function layoutMap(map) {
    var cfg = map.settings || DEFAULT_SETTINGS;
    var positions = {};
    var layout = map.layout || 'right';
    var vis = visibleSet(map);
    var hiddenIds = Object.keys(vis.hidden);

    function sizeOf(node) { return estimateNodeSize(node, cfg); }
    function place(id, x, y) {
      var node = nodeById(map, id);
      var s = sizeOf(node);
      positions[id] = { x: x, y: y, w: s.w, h: s.h };
    }

    function algoPositions() {
      var root = nodeById(map, map.rootId);
      if (!root) return;
      if (layout === 'right') layoutRight(root, 0, 0, 1);
      else if (layout === 'left') layoutLeft(root, 0, 0, 1);
      else if (layout === 'both') layoutBoth(root, 0, 0);
      else if (layout === 'org') layoutOrg(root, 0, 0);
      else if (layout === 'radial') layoutRadial(root, 0, 0);
      else if (layout === 'fishbone') layoutFishbone(root, 0, 0);
    }

    function visibleKids(id) {
      return childrenOf(map, id).filter(function (k) { return !vis.hidden[k.id]; });
    }

    /* right */
    function layoutRight(node, depth, topY, side) {
      var kids = visibleKids(node.id);
      var s = sizeOf(node);
      if (kids.length === 0) {
        place(node.id, depth * (s.w + H_GAP), topY);
        return s.h;
      }
      var totalH = 0;
      var y = topY;
      var kidHeights = kids.map(function (k) {
        var kh = layoutRight(k, depth + 1, y, side);
        y += kh + V_GAP;
        return kh;
      });
      totalH = kidHeights.reduce(function (a, b) { return a + b; }, 0) + V_GAP * (kids.length - 1);
      var nodeY = topY + totalH / 2 - s.h / 2;
      place(node.id, depth * (s.w + H_GAP), nodeY);
      return totalH;
    }

    /* left（镜像 right） */
    function layoutLeft(root, depth, topY, side) {
      // 先按 right 算深度，再镜像 x
      var rightPositions = {};
      function placeLeft(id, x, y, w, h) { rightPositions[id] = { x: x, y: y, w: w, h: h }; }
      function recur(node, d, top) {
        var kids = visibleKids(node.id);
        var s = sizeOf(node);
        if (kids.length === 0) { placeLeft(node.id, d * (s.w + H_GAP), top, s.w, s.h); return s.h; }
        var y = top; var total = 0;
        var hs = kids.map(function (k) { var kh = recur(k, d + 1, y); y += kh + V_GAP; return kh; });
        total = hs.reduce(function (a, b) { return a + b; }, 0) + V_GAP * (kids.length - 1);
        placeLeft(node.id, d * (s.w + H_GAP), top + total / 2 - s.h / 2, s.w, s.h);
        return total;
      }
      recur(root, 0, topY);
      var maxX = 0;
      Object.keys(rightPositions).forEach(function (k) { maxX = Math.max(maxX, rightPositions[k].x); });
      Object.keys(rightPositions).forEach(function (k) {
        var p = rightPositions[k];
        positions[k] = { x: maxX - p.x, y: p.y, w: p.w, h: p.h };
      });
    }

    /* both：根的子树按高度均衡分左右 */
    function layoutBoth(root, topY, side) {
      var kids = visibleKids(root.id);
      var s = sizeOf(root);
      // 先算各子树高度
      var subtree = kids.map(function (k) {
        var h = subtreeHeight(k);
        return { node: k, h: h };
      });
      var half = Math.ceil(subtree.length / 2);
      var left = subtree.slice(0, half);
      var right = subtree.slice(half);

      function stackRight(list, depth, top) {
        var y = top;
        list.forEach(function (item) {
          layoutRight(item.node, depth, y, 1);
          y += item.h + V_GAP;
        });
      }
      function stackLeft(list, depth, top) {
        var y = top;
        list.forEach(function (item) {
          layoutLeftSingle(item.node, depth, y);
          y += item.h + V_GAP;
        });
      }
      var totalH = subtree.reduce(function (a, b) { return a + b.h; }, 0) + V_GAP * (subtree.length - 1);
      place(root.id, 0, topY + totalH / 2 - s.h / 2);
      stackRight(right, 1, topY);
      stackLeft(left, 1, topY);
    }

    function subtreeHeight(node) {
      var kids = visibleKids(node.id);
      var s = sizeOf(node);
      if (kids.length === 0) return s.h;
      var h = kids.reduce(function (a, k) { return a + subtreeHeight(k); }, 0) + V_GAP * (kids.length - 1);
      return Math.max(s.h, h);
    }

    function layoutLeftSingle(node, depth, topY) {
      var kids = visibleKids(node.id);
      var s = sizeOf(node);
      if (kids.length === 0) {
        positions[node.id] = { x: -(depth * (s.w + H_GAP)), y: topY, w: s.w, h: s.h };
        return s.h;
      }
      var y = topY;
      var hs = kids.map(function (k) { var kh = layoutLeftSingle(k, depth + 1, y); y += kh + V_GAP; return kh; });
      var total = hs.reduce(function (a, b) { return a + b; }, 0) + V_GAP * (kids.length - 1);
      positions[node.id] = { x: -(depth * (s.w + H_GAP)), y: topY + total / 2 - s.h / 2, w: s.w, h: s.h };
      return total;
    }

    /* org：自上而下 */
    function layoutOrg(root, topX, topY) {
      function measure(node) {
        var kids = visibleKids(node.id);
        var s = sizeOf(node);
        if (!kids.length) return { w: s.w, h: s.h };
        var km = kids.map(measure);
        var totalW = km.reduce(function (a, b) { return a + b.w; }, 0) + COL_GAP * (km.length - 1);
        return { w: Math.max(s.w, totalW), h: s.h };
      }
      function place(node, row, xCenter) {
        var kids = visibleKids(node.id);
        var s = sizeOf(node);
        positions[node.id] = { x: xCenter - s.w / 2, y: row * (s.h + ROW_GAP), w: s.w, h: s.h };
        if (!kids.length) return;
        var km = kids.map(measure);
        var totalW = km.reduce(function (a, b) { return a + b.w; }, 0) + COL_GAP * (km.length - 1);
        var cx = xCenter - totalW / 2;
        kids.forEach(function (k, i) {
          var kc = cx + km[i].w / 2;
          place(k, row + 1, kc);
          cx += km[i].w + COL_GAP;
        });
      }
      var rm = measure(root);
      place(root, 0, rm.w / 2);
    }

    /* radial：中心放射 */
    function layoutRadial(root, cx, cy) {
      var s = sizeOf(root);
      positions[root.id] = { x: cx - s.w / 2, y: cy - s.h / 2, w: s.w, h: s.h };
      var kids = visibleKids(root.id);
      if (kids.length === 0) return;
      var angleStep = (Math.PI * 2) / kids.length;
      kids.forEach(function (k, i) {
        var ang = -Math.PI / 2 + i * angleStep;
        placeRadial(k, 1, ang, ang - angleStep / 2, ang + angleStep / 2, RADIAL_R1);
      });
    }

    function placeRadial(node, depth, ang, a0, a1, radius) {
      var kids = visibleKids(node.id);
      var s = sizeOf(node);
      var x = Math.cos(ang) * radius - s.w / 2;
      var y = Math.sin(ang) * radius - s.h / 2;
      positions[node.id] = { x: x, y: y, w: s.w, h: s.h };
      if (kids.length === 0) return;
      var step = (a1 - a0) / kids.length;
      kids.forEach(function (k, i) {
        var ka = a0 + step * (i + 0.5);
        placeRadial(k, depth + 1, ka, a0 + step * i, a0 + step * (i + 1), RADIAL_R1 + depth * 200);
      });
    }

    /* fishbone：主轴横向，一级分支上下交替 */
    function layoutFishbone(root, topX, topY) {
      var kids = visibleKids(root.id);
      var s = sizeOf(root);
      var spineY = topY + subtreeHeight(root) / 2;
      place(root.id, topX, spineY - s.h / 2);
      var above = [];
      var below = [];
      kids.forEach(function (k, i) { (i % 2 === 0 ? below : above).push(k); });
      function stack(list, side) {
        var cursor = side > 0 ? spineY + 20 : spineY - 20;
        list.forEach(function (k) {
          var h = subtreeHeight(k);
          var top = side > 0 ? cursor : cursor - h;
          placeFishbone(k, 1, side, top);
          cursor = side > 0 ? cursor + h + V_GAP : cursor - h - V_GAP;
        });
      }
      stack(below, 1);
      stack(above, -1);
    }

    function placeFishbone(node, depth, side, topY) {
      var kids = visibleKids(node.id);
      var s = sizeOf(node);
      var x = depth * (s.w + COL_GAP);
      positions[node.id] = { x: x, y: topY, w: s.w, h: s.h };
      if (!kids.length) return s.h;
      var y = topY;
      kids.forEach(function (k) { var kh = placeFishbone(k, depth + 1, side, y); y += kh + V_GAP; });
      return subtreeHeight(node);
    }

    algoPositions();

    // autoLayout=false：有手动 position 的节点覆盖算法位置
    if (cfg.autoLayout === false) {
      map.nodes.forEach(function (n) {
        if (n.position && typeof n.position.x === 'number' && typeof n.position.y === 'number') {
          var s = sizeOf(n);
          positions[n.id] = { x: n.position.x, y: n.position.y, w: s.w, h: s.h };
        }
      });
    }

    // 计算 bounds
    var minX = Infinity, minY = Infinity, maxX = -Infinity, maxY = -Infinity;
    Object.keys(positions).forEach(function (id) {
      var p = positions[id];
      minX = Math.min(minX, p.x); minY = Math.min(minY, p.y);
      maxX = Math.max(maxX, p.x + p.w); maxY = Math.max(maxY, p.y + p.h);
    });
    if (!isFinite(minX)) { minX = 0; minY = 0; maxX = 0; maxY = 0; }
    var bounds = { x: minX, y: minY, width: maxX - minX, height: maxY - minY };

    return {
      positions: positions,
      width: maxX - minX,
      height: maxY - minY,
      bounds: bounds,
      hidden: hiddenIds
    };
  }

  /* ------------------------------------------------------------------ */
  /* 连线路径                                                            */
  /* ------------------------------------------------------------------ */

  function rectCenter(r) {
    return { x: r.x + r.w / 2, y: r.y + r.h / 2 };
  }

  function sideOf(a, b) {
    var ca = rectCenter(a); var cb = rectCenter(b);
    var dx = cb.x - ca.x; var dy = cb.y - ca.y;
    if (Math.abs(dx) >= Math.abs(dy)) return dx >= 0 ? 'right' : 'left';
    return dy >= 0 ? 'bottom' : 'top';
  }

  function anchor(r, side) {
    switch (side) {
      case 'left': return { x: r.x, y: r.y + r.h / 2 };
      case 'right': return { x: r.x + r.w, y: r.y + r.h / 2 };
      case 'top': return { x: r.x + r.w / 2, y: r.y };
      case 'bottom': return { x: r.x + r.w / 2, y: r.y + r.h };
      default: return { x: r.x + r.w / 2, y: r.y + r.h / 2 };
    }
  }

  function normalizeRect(r) {
    if (!r) return { x: 0, y: 0, w: 0, h: 0 };
    if (typeof r.w !== 'number' || typeof r.h !== 'number') {
      return { x: r.x - (r.w || 0) / 2, y: r.y - (r.h || 0) / 2, w: r.w || 0, h: r.h || 0 };
    }
    return r;
  }

  /**
   * 计算矩形到矩形的连接路径。
   * connection: curve | elbow | straight | tapered；side 可强制指定出口方向。
   * 返回 { d, labelX, labelY }。
   */
  function connectionPath(sourceRect, targetRect, connection, side) {
    var a = normalizeRect(sourceRect);
    var b = normalizeRect(targetRect);
    var sideA = side || sideOf(a, b);
    var sideB = side === 'right' ? 'left' : side === 'left' ? 'right' : side === 'top' ? 'bottom' : side === 'bottom' ? 'top' : sideOf(b, a);
    var p1 = anchor(a, sideA);
    var p2 = anchor(b, sideB);
    var conn = connection || 'curve';
    var d;
    var labelX = (p1.x + p2.x) / 2;
    var labelY = (p1.y + p2.y) / 2;

    if (conn === 'straight') {
      d = 'M ' + p1.x + ' ' + p1.y + ' L ' + p2.x + ' ' + p2.y;
    } else if (conn === 'elbow') {
      var midX = (p1.x + p2.x) / 2;
      d = 'M ' + p1.x + ' ' + p1.y + ' L ' + midX + ' ' + p1.y + ' L ' + midX + ' ' + p2.y + ' L ' + p2.x + ' ' + p2.y;
    } else {
      // curve / tapered（tapered 渲染端可变线宽，path 仍用贝塞尔）
      var dx = Math.abs(p2.x - p1.x);
      var off = Math.max(30, dx / 2);
      var c1x = p1.x + (sideA === 'right' ? off : sideA === 'left' ? -off : 0);
      var c1y = p1.y + (sideA === 'bottom' ? off : sideA === 'top' ? -off : 0);
      var c2x = p2.x + (sideB === 'left' ? -off : sideB === 'right' ? off : 0);
      var c2y = p2.y + (sideB === 'top' ? -off : sideB === 'bottom' ? off : 0);
      d = 'M ' + p1.x + ' ' + p1.y + ' C ' + c1x + ' ' + c1y + ', ' + c2x + ' ' + c2y + ', ' + p2.x + ' ' + p2.y;
    }
    return { d: d, labelX: labelX, labelY: labelY };
  }

  /**
   * edgePath(from, to, style)：直接返回 SVG path d。
   */
  function edgePath(from, to, style) {
    return connectionPath(from, to, style).d;
  }

  /* ------------------------------------------------------------------ */
  /* 导入 / 导出                                                        */
  /* ------------------------------------------------------------------ */

  function treeLines(node, depth, lines, prefix) {
    var mark = prefix + '- ';
    lines.push({ depth: depth, text: node.text });
    var kids = node.children || [];
    kids.forEach(function (k) { treeLines(k, depth + 1, lines, prefix); });
  }

  function outlineText(map) {
    var tree = treeOf(map, map.rootId);
    if (!tree) return '';
    var lines = [];
    treeLines(tree, 0, lines, '');
    return lines.map(function (l) { return new Array(l.depth * 2 + 1).join('  ') + l.text; }).join('\n');
  }

  function markdownOf(map) {
    var tree = treeOf(map, map.rootId);
    if (!tree) return '';
    var out = ['# ' + tree.text, ''];
    function walk(node, depth) {
      var kids = node.children || [];
      kids.forEach(function (k) {
        var indent = '  '.repeat(depth);
        out.push(indent + '- ' + k.text);
        walk(k, depth + 1);
      });
    }
    walk(tree, 1);
    return out.join('\n');
  }

  function copyBranchMarkdown(map, nodeId) {
    var node = nodeById(map, nodeId);
    if (!node) return '';
    var tree = treeOf(map, nodeId);
    var lines = ['- ' + tree.text];
    function walk(n, depth) {
      (n.children || []).forEach(function (k) {
        var indent = '  '.repeat(depth);
        lines.push(indent + '- ' + k.text);
        walk(k, depth + 1);
      });
    }
    walk(tree, 1);
    return lines.join('\n');
  }

  /**
   * 解析 Markdown 大纲。返回 { title?, tree }。
   * 支持井号标题、减号/星号/加号列表、数字列表、Tab/2/4 空格缩进、纯缩进行。
   */
  function parseMarkdownOutline(text) {
    var rawLines = String(text == null ? '' : text).split(/\r?\n/);
    var entries = [];
    var title = null;

    var headRe = /^(\s*)(#{1,6})\s+(.*)$/;
    var listRe = /^(\s*)(?:[-*+]|\d+\.)\s+(.*)$/;

    for (var i = 0; i < rawLines.length; i++) {
      var line = rawLines[i];
      if (!line.trim()) continue;
      var hm = headRe.exec(line);
      if (hm) {
        var htext = hm[3].trim();
        var indent = hm[1].replace(/\t/g, '  ').length;
        if (title == null) title = htext;
        entries.push({ depth: Math.floor(indent / 2), text: htext, heading: true });
        continue;
      }
      var lm = listRe.exec(line);
      if (lm) {
        var ltext = lm[2].trim();
        var lindent = lm[1].replace(/\t/g, '  ').length;
        entries.push({ depth: Math.floor(lindent / 2), text: ltext, heading: false });
        continue;
      }
      // 纯缩进行
      var plain = line.match(/^(\s*)(.*)$/);
      var pindent = plain[1].replace(/\t/g, '  ').length;
      entries.push({ depth: Math.floor(pindent / 2), text: plain[2].trim(), heading: false });
    }

    if (entries.length === 0) return { title: title || undefined, tree: { text: title || '中心主题', children: [] } };

    // 以第一条作为根；其余按深度挂接
    var root = { text: entries[0].text, children: [] };
    var stack = [{ depth: entries[0].depth, node: root }];
    for (var e = 1; e < entries.length; e++) {
      var ent = entries[e];
      if (!ent.text) continue;
      while (stack.length > 1 && stack[stack.length - 1].depth >= ent.depth) stack.pop();
      var parent = stack[stack.length - 1].node;
      var child = { text: ent.text, children: [] };
      parent.children.push(child);
      stack.push({ depth: ent.depth, node: child });
    }

    return { title: title || undefined, tree: root };
  }

  function toOpml(map) {
    var tree = treeOf(map, map.rootId);
    if (!tree) return '';
    function outlineXml(node, depth) {
      var kids = (node.children || []).map(function (k) { return outlineXml(k, depth + 1); }).join('');
      var indent = new Array(depth * 2 + 1).join('  ');
      var inner = kids ? '\n' + kids + '\n' + indent : '';
      return indent + '<outline text="' + escXml(node.text) + '">' + inner + '</outline>';
    }
    var head = '<head><title>' + escXml(map.title || '思维导图') + '</title></head>';
    var body = '<body>\n' + outlineXml(tree, 1) + '\n</body>';
    return '<?xml version="1.0" encoding="UTF-8"?>\n<opml version="2.0">\n' + head + '\n' + body + '\n</opml>';
  }

  function parseOpmlRegex(xml) {
    // 无 DOMParser 兜底：按 outline 开/闭标签栈解析
    var out = { title: null, tree: null };
    var headTitle = /<head>[\s\S]*?<title>([\s\S]*?)<\/title>[\s\S]*?<\/head>/i.exec(xml);
    if (headTitle) out.title = unescXml(headTitle[1].trim());
    var stack = [];
    var re = /<outline\b[^>]*?\/?>|<\/outline>/gi;
    var m;
    while ((m = re.exec(xml)) !== null) {
      var tok = m[0];
      if (/^<\/outline>/i.test(tok)) { stack.pop(); continue; }
      var text = /\btext\s*=\s*"([^"]*)"/i.exec(tok);
      var node = { text: text ? unescXml(text[1]) : '', children: [] };
      if (stack.length === 0) out.tree = node;
      else stack[stack.length - 1].node.children.push(node);
      if (!/\/>$/.test(tok)) stack.push({ node: node });
    }
    if (!out.tree) out.tree = { text: out.title || '中心主题', children: [] };
    return out;
  }

  /**
   * 解析 OPML。DOMParser 可用时优先，Node 下正则兜底。
   * 返回 { title?, tree }。
   */
  function fromOpml(xml) {
    xml = String(xml == null ? '' : xml);
    var hasDom = typeof DOMParser !== 'undefined';
    if (hasDom) {
      try {
        var doc = new DOMParser().parseFromString(xml, 'text/xml');
        var err = doc.querySelector('parsererror');
        if (err) throw new Error('opml parse error');
        var titleEl = doc.querySelector('head > title');
        var title = titleEl ? unescXml(titleEl.textContent.trim()) : null;
        var rootEl = doc.querySelector('body > outline');
        function read(el) {
          var node = { text: unescXml(el.getAttribute('text') || ''), children: [] };
          var kids = el.children;
          for (var i = 0; i < kids.length; i++) {
            if (kids[i].tagName && kids[i].tagName.toLowerCase() === 'outline') node.children.push(read(kids[i]));
          }
          return node;
        }
        var tree = rootEl ? read(rootEl) : { text: title || '中心主题', children: [] };
        return { title: title || undefined, tree: tree };
      } catch (e) {
        return parseOpmlRegex(xml);
      }
    }
    return parseOpmlRegex(xml);
  }

  /* ------------------------------------------------------------------ */
  /* 搜索 / 统计                                                         */
  /* ------------------------------------------------------------------ */

  function searchNodes(map, query, filters) {
    filters = filters || {};
    var q = String(query == null ? '' : query).trim().toLowerCase();
    var hits = [];
    var nodes = map.nodes || [];

    function matchFilters(node) {
      if (filters.status && node.status !== filters.status) return false;
      if (filters.priority && node.priority !== filters.priority) return false;
      if (filters.tag && node.tags.indexOf(filters.tag) < 0) return false;
      if (filters.assignee && node.assignee !== filters.assignee) return false;
      if (filters.taskOnly && !node.taskId) return false;
      return true;
    }

    for (var i = 0; i < nodes.length; i++) {
      var n = nodes[i];
      if (!matchFilters(n)) continue;
      var fields = [];
      if (q) {
        if (n.text && n.text.toLowerCase().indexOf(q) >= 0) fields.push('text');
        if (n.note && n.note.toLowerCase().indexOf(q) >= 0) fields.push('note');
        var tagHit = n.tags.some(function (t) { return String(t).toLowerCase().indexOf(q) >= 0; });
        if (tagHit) fields.push('tag');
      } else {
        fields.push('text');
      }
      if (fields.length === 0) continue;
      var pathTexts = pathOf(map, n.id).map(function (pid) {
        var p = nodeById(map, pid);
        return p ? p.text : '';
      });
      hits.push({ id: n.id, field: fields[0], fields: fields, path: pathTexts });
    }
    return { ids: hits.map(function (h) { return h.id; }), hits: hits };
  }

  function stats(map) {
    var nodes = map.nodes || [];
    var words = 0;
    var done = 0, doing = 0, todo = 0, blocked = 0;
    var progressSum = 0;
    var maxDepth = 0;

    for (var i = 0; i < nodes.length; i++) {
      var n = nodes[i];
      words += String(n.text || '').length + String(n.note || '').length;
      if (n.status === 'done') done++;
      else if (n.status === 'doing') doing++;
      else if (n.status === 'todo') todo++;
      else if (n.status === 'blocked') blocked++;
      progressSum += n.progress || 0;
      var depth = pathOf(map, n.id).length - 1;
      if (depth > maxDepth) maxDepth = depth;
    }

    return {
      nodes: nodes.length,
      edges: (map.edges || []).length,
      words: words,
      done: done,
      doing: doing,
      todo: todo,
      blocked: blocked,
      progressAvg: nodes.length ? Math.round(progressSum / nodes.length) : 0,
      maxDepth: maxDepth
    };
  }

  /* ------------------------------------------------------------------ */
  /* 活动 / 时间格式化                                                   */
  /* ------------------------------------------------------------------ */

  function activityText(item) {
    if (!item) return '';
    var who = item.byName || item.by || '';
    var label = item.label || '';
    return [who, label].filter(Boolean).join(' ').trim();
  }

  function fmtTime(ts) {
    if (!ts) return '';
    var d = new Date(ts);
    if (isNaN(d.getTime())) return '';
    var pad = function (v) { return v < 10 ? '0' + v : '' + v; };
    var hh = pad(d.getHours());
    var mm = pad(d.getMinutes());
    var now = new Date();
    var sameDay = d.toDateString() === now.toDateString();
    if (sameDay) return hh + ':' + mm;
    return d.getFullYear() + '-' + pad(d.getMonth() + 1) + '-' + pad(d.getDate()) + ' ' + hh + ':' + mm;
  }

  /* ------------------------------------------------------------------ */
  /* 草稿创建                                                            */
  /* ------------------------------------------------------------------ */

  function createDraftMap(template, title) {
    var tpl = TEMPLATES[template] || TEMPLATES.blank;
    var tree = tpl.buildTree();
    var map = normalizeMap({
      id: 'map-1',
      title: title || tpl.title || '未命名导图',
      description: tpl.description || '',
      layout: 'right',
      theme: deepClone(DEFAULT_THEME),
      settings: deepClone(DEFAULT_SETTINGS)
    });
    var built = buildTreeFromInput(tree, { next: 2 }, 'n-1');
    built.nodes.forEach(function (n) {
      n.createdBy = 'user';
      n.updatedAt = 0;
    });
    map.nodes = built.nodes;
    map.rootId = built.rootId;
    map.revision = 1;
    map.createdAt = nowTs();
    map.updatedAt = map.createdAt;
    normalizeOrder(map);
    return map;
  }

  /* ------------------------------------------------------------------ */
  /* 导出                                                                */
  /* ------------------------------------------------------------------ */

  return {
    VERSION: VERSION,
    LAYOUTS: LAYOUTS,
    SHAPES: SHAPES,
    STATUSES: STATUSES,
    PRIORITIES: PRIORITIES,
    PALETTE: PALETTE,
    ICONS: ICONS,
    TEMPLATES: TEMPLATES,
    DEFAULT_THEME: DEFAULT_THEME,
    DEFAULT_SETTINGS: DEFAULT_SETTINGS,
    THEME_PRESETS: THEME_PRESETS,

    normalizeMap: normalizeMap,
    createDraftMap: createDraftMap,

    childrenOf: childrenOf,
    nodeById: nodeById,
    pathOf: pathOf,
    ancestorsOf: ancestorsOf,
    descendantsOf: descendantsOf,
    isDescendant: isDescendant,
    canMoveTo: canMoveTo,
    siblingIndex: siblingIndex,
    treeOf: treeOf,

    applyLocalOps: applyLocalOps,

    layoutMap: layoutMap,

    estimateNodeSize: estimateNodeSize,
    nodeSize: nodeSize,
    wrapText: wrapText,

    connectionPath: connectionPath,
    edgePath: edgePath,

    outlineText: outlineText,
    markdownOf: markdownOf,
    parseMarkdownOutline: parseMarkdownOutline,
    toOpml: toOpml,
    fromOpml: fromOpml,
    copyBranchMarkdown: copyBranchMarkdown,

    searchNodes: searchNodes,
    stats: stats,
    activityText: activityText,
    fmtTime: fmtTime,
    uid: uid,
    safeLink: safeLink
  };
});
