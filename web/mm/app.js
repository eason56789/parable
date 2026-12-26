/*!
 * web/mm/app.js — 思维导图主控制器（MM.app）
 * 经典 IIFE，挂载 window.MM.app；同时提供 module.exports 便于 `node --check` 语法校验。
 *
 * 本模块是 core / Canvas / Inspector / AI 四个模块之上的总集成器：
 *  - 持有导图列表、当前导图、选中、视口、搜索/筛选、面板开关等全局状态；
 *  - 实现 host 对象，向 Canvas / Inspector / AI 暴露契约方法；
 *  - 负责与后端 mindmap / team 接口通信、乐观更新、CAS 重试、SSE 同步；
 *  - 渲染左栏导图列表、工具栏、状态栏、右键菜单、各类弹层与导入导出。
 *
 * 不直接操作其它模块的内部 DOM；所有面板内容均通过 MM.core / MM.Canvas /
 * MM.Inspector / MM.AI 的公开接口驱动。
 */
(function (global) {
  'use strict';

  var MM = (global.MM = global.MM || {});

  // ---------------------------------------------------------------------------
  // 本地工具（不依赖 index.html 内部 helper）
  // ---------------------------------------------------------------------------

  function escHtml(v) {
    return String(v == null ? '' : v)
      .replace(/&/g, '&amp;')
      .replace(/</g, '&lt;')
      .replace(/>/g, '&gt;')
      .replace(/"/g, '&quot;')
      .replace(/'/g, '&#39;');
  }

  function deepClone(v) {
    if (v == null) return v;
    try {
      if (typeof structuredClone === 'function') return structuredClone(v);
      return JSON.parse(JSON.stringify(v));
    } catch (e) {
      return v;
    }
  }

  function safeFileName(title) {
  var s = String(title || '').replace(/[\\/:*?"<>|\x00-\x1f]/g, ' ').trim();
  if (!s) s = 'mindmap';
  return s.slice(0, 120);
}

function debounce(fn, ms) {
  var t = null;
  return function () {
    var args = arguments, self = this;
    if (t) clearTimeout(t);
    t = setTimeout(function () { fn.apply(self, args); }, ms);
  };
}

function clamp(n, a, b) { return Math.max(a, Math.min(b, n)); }

function el(tag, cls, text) {
  var d = document.createElement(tag);
  if (cls) d.className = cls;
  if (text != null) d.textContent = text;
  return d;
}

// ---------------------------------------------------------------------------
// 双语文案
// ---------------------------------------------------------------------------

var I18N = {
  zh: {
    appTitle: '思维导图',
    railNew: '新建导图',
    railSearch: '搜索导图…',
    railEmpty: '还没有导图，点「新建导图」开始。',
    railLoadError: '导图加载失败',
    retry: '重试',
    emptySession: '先打开一个会话，再使用思维导图。',
    moduleMissing: '思维导图模块未加载（MM.core 缺失），请刷新页面。',
    newMap: '新建导图',
    duplicate: '复制',
    rename: '重命名',
    delete: '删除',
    export: '导出',
    fromTeam: '从团队任务生成',
    addChild: '添加子节点',
    addSibling: '添加同级节点',
    undo: '撤销',
    redo: '重做',
    connect: '连线',
    collapseAll: '折叠全部',
    expandAll: '展开全部',
    fit: '适应画布',
    search: '搜索节点…',
    filter: '筛选',
    present: '演示模式',
    import: '导入',
    ai: 'AI 副驾',
    outline: '大纲',
    shortcuts: '快捷键',
    tabProps: '节点属性',
    tabOutline: '大纲',
    tabAi: 'AI 编辑',
    saved: '已保存',
    saving: '保存中…',
    aiBusy: 'AI 编辑中',
    more: '更多',
    copy: '复制',
    cut: '剪切',
    paste: '粘贴',
  },
  en: {
    appTitle: 'Mindmap',
    railNew: 'New map',
    railSearch: 'Search maps…',
    railEmpty: 'No maps yet — click "New map" to start.',
    railLoadError: 'Failed to load mindmaps',
    retry: 'Retry',
    emptySession: 'Open a conversation to use the mindmap.',
    moduleMissing: 'Mindmap module not loaded (MM.core missing). Reload the page.',
    newMap: 'New map',
    duplicate: 'Duplicate',
    rename: 'Rename',
    delete: 'Delete',
    export: 'Export',
    fromTeam: 'Generate from team tasks',
    addChild: 'Add child',
    addSibling: 'Add sibling',
    undo: 'Undo',
    redo: 'Redo',
    connect: 'Connect',
    collapseAll: 'Collapse all',
    expandAll: 'Expand all',
    fit: 'Fit canvas',
    search: 'Search nodes…',
    filter: 'Filter',
    present: 'Present',
    import: 'Import',
    ai: 'AI panel',
    outline: 'Outline',
    shortcuts: 'Shortcuts',
    tabProps: 'Properties',
    tabOutline: 'Outline',
    tabAi: 'AI Edit',
    saved: 'Saved',
    saving: 'Saving…',
    aiBusy: 'AI editing',
    more: 'More',
    copy: 'Copy',
    cut: 'Cut',
    paste: 'Paste',
  }
};

// ---------------------------------------------------------------------------
// 内联 SVG 图标（不依赖 ctx.ic）
// ---------------------------------------------------------------------------

var ICONS = {
  plus: '<path d="M10 4v12M4 10h12" />',
  trash: '<path d="M5 7h10M8 7V5h4v2m-6 0l1 9h4l1-9" />',
  undo: '<path d="M8 5L4 9l4 4M4 9h9a5 5 0 010 10h-3" />',
  redo: '<path d="M12 5l4 4-4 4M16 9H7a5 5 0 000 10h3" />',
  link: '<path d="M8 12a4 4 0 005.66.66l2-2a4 4 0 00-5.66-5.66l-1 1M12 12a4 4 0 00-5.66-.66l-2 2a4 4 0 005.66 5.66l1-1" />',
  collapse: '<path d="M4 7h16M4 12h10M4 17h16" />',
  expand: '<path d="M4 7h16M4 12h16M4 17h16" />',
  layout: '<rect x="3" y="3" width="6" height="6" rx="1.5" /><rect x="11" y="3" width="6" height="6" rx="1.5" /><rect x="3" y="11" width="6" height="6" rx="1.5" /><path d="M14 11l3 3M17 11l-3 3" />',
  fit: '<path d="M4 9V4h5M16 4h4v5M20 15v5h-5M9 20H4v-5" />',
  search: '<circle cx="9" cy="9" r="5" /><path d="M13 13l4 4" />',
  filter: '<path d="M3 5h18l-7 8v5l-4 2v-7z" />',
  present: '<path d="M4 5h16v10H4z" /><path d="M8 19h8M12 15v4" />',
  import: '<path d="M12 4v10M7 9l5 5 5-5" /><path d="M4 19h16" />',
  export: '<path d="M12 14V4M7 9l5-5 5 5" /><path d="M4 19h16" />',
  ai: '<path d="M12 3l2.5 5.5L20 11l-5.5 2.5L12 19l-2.5-5.5L4 11l5.5-2.5z" />',
  outline: '<path d="M8 6h10M8 12h10M8 18h10" /><circle cx="4" cy="6" r="1.3" /><circle cx="4" cy="12" r="1.3" /><circle cx="4" cy="18" r="1.3" />',
  help: '<circle cx="10" cy="10" r="6.5" /><path d="M10 7.2a1.6 1.6 0 013.1.6c0 1.2-1.6 1.6-1.6 2.7M10 14.6h.01" />',
  copy: '<rect x="8" y="8" width="9" height="9" rx="1.5" /><path d="M5 15V5h10" />',
  cut: '<circle cx="6" cy="6" r="2" /><circle cx="6" cy="14" r="2" /><path d="M8 7.5L17 16M8 12.5L17 4" />',
  paste: '<rect x="5" y="8" width="10" height="9" rx="1.5" /><path d="M9 8V5h4v3" />',
  more: '<circle cx="5" cy="10" r="1.2" /><circle cx="10" cy="10" r="1.2" /><circle cx="15" cy="10" r="1.2" />',
  rename: '<path d="M4 16l9-9 4 4-9 9H4z" /><path d="M13 7l2 2" />',
  file: '<path d="M6 3h8l4 4v10H6z" /><path d="M14 3v4h4" />',
  close: '<path d="M6 6l8 8M14 6l-8 8" />',
  chevronRight: '<path d="M7 5l6 5-6 5" />',
  chevronDown: '<path d="M5 7l5 6 5-6" />',
  prev: '<path d="M12 6l-6 6 6 6" />',
  next: '<path d="M8 6l6 6-6 6" />',
  task: '<rect x="4" y="4" width="12" height="12" rx="2" /><path d="M7.5 10l2 2 3.5-4" />',
  rail: '<rect x="3" y="4" width="14" height="12" rx="1.5" /><path d="M8.5 4v12" />'
};

function icon(name) {
  var body = ICONS[name] || ICONS.file;
  return '<svg viewBox="0 0 20 20" fill="none" stroke="currentColor" stroke-width="1.5" ' +
    'stroke-linecap="round" stroke-linejoin="round" aria-hidden="true">' + body + '</svg>';
}

// ---------------------------------------------------------------------------
// 应用实例状态
// ---------------------------------------------------------------------------

var app = {
  rootEl: null,
  ctx: null,
  mounted: false,
  outlineOnly: false,

  maps: [],
  activeId: null,
  map: null,
  selection: { nodes: [], edges: [], primary: null },

  viewByMap: {},
  searchQuery: '',
  searchHits: { ids: [], hits: [] },
  searchIdx: -1,
  filter: { status: '', priority: '', tag: '', assignee: '', taskOnly: false },

  activeTab: 'props',
  aiOpen: true,
  outlineOpen: false,
  presenting: false,

  saving: false,
  busyAi: false,
  lastError: null,
  clipboard: null,
  outlineShowAll: false,
  railOpen: true,
  exportOpen: false,
  filterOpen: false,
  filterEl: null,

  tasks: [],
  members: [],

  ignoreSseUntil: 0,
  opChain: Promise.resolve(),
  pendingCreated: [],
  createdTemp: [],

  canvas: null,
  inspector: null,
  outline: null,
  ai: null,

  els: {},
  timers: {},
  modals: [],
  mq: null,
  disposed: false
};

// ---------------------------------------------------------------------------
// 基础访问器
// ---------------------------------------------------------------------------

function ctx() { return app.ctx || {}; }
function isZh() { return ctx().lang !== 'en'; }
function t(key, vars) {
  var dict = I18N[isZh() ? 'zh' : 'en'];
  var s = dict[key] != null ? dict[key] : (I18N.zh[key] != null ? I18N.zh[key] : key);
  if (vars) {
    Object.keys(vars).forEach(function (k) {
      s = String(s).replace(new RegExp('\\{' + k + '\\}', 'g'), String(vars[k]));
    });
  }
  return s;
}

function api(path, opts) {
  var c = ctx();
  if (typeof c.api !== 'function') return Promise.reject(new Error('api unavailable'));
  return c.api(path, opts || {});
}

function hasCore() { return MM.core && typeof MM.core === 'object'; }

function sessionId() { return ctx().sessionId || ''; }

function existsNode(id) {
  return !!(app.map && app.map.nodes && app.map.nodes.some(function (n) { return n.id === id; }));
}
function existsEdge(id) {
  return !!(app.map && app.map.edges && app.map.edges.some(function (e) { return e.id === id; }));
}
function nodeById(id) {
  if (!app.map || !app.map.nodes) return null;
  for (var i = 0; i < app.map.nodes.length; i++) if (app.map.nodes[i].id === id) return app.map.nodes[i];
  return null;
}
function selNodeIds() {
  return app.selection.nodes.filter(existsNode);
}
function selEdgeIds() {
  return app.selection.edges.filter(existsEdge);
}
function primaryNodeId() {
  if (app.selection.primary && existsNode(app.selection.primary)) return app.selection.primary;
  var n = selNodeIds();
  return n.length ? n[0] : null;
}
function rootId() { return app.map ? app.map.rootId : null; }

// ---------------------------------------------------------------------------
// 提示 / 确认
// ---------------------------------------------------------------------------

function toast(msg) {
  var c = ctx();
  if (typeof c.toast === 'function') { c.toast(msg); return; }
  // 本地兜底：浮层小字，2.2s 自动消失。
  var host = document.getElementById('mm-local-toast');
  if (!host) {
    host = el('div', 'mm-local-toast');
  }
  host.textContent = msg;
  host.classList.add('show');
  if (app.timers.toast) clearTimeout(app.timers.toast);
  app.timers.toast = setTimeout(function () { host.classList.remove('show'); }, 2200);
  if (!host.parentNode && app.rootEl) app.rootEl.appendChild(host);
}

function confirmBox(message, opts) {
  var c = ctx();
  if (typeof c.confirmBox === 'function') {
    try { return Promise.resolve(c.confirmBox(message, opts || {})); }
    catch (e) { return Promise.resolve(false); }
  }
  // 本地确认弹层，Promise<boolean>。
  return new Promise(function (resolve) {
    var wrap = el('div', 'mm-modal-wrap');
    var box = el('div', 'mm-modal');
  var title = el('div', 'mm-modal__title', message);
  var row = el('div', 'mm-modal__row');
  var ok = el('button', 'btn danger', (opts && opts.ok) || (isZh() ? '确定' : 'Confirm'));
  var cancel = el('button', 'btn ghost', (opts && opts.cancel) || (isZh() ? '取消' : 'Cancel'));
  var done = false;
  var finish = function (v) {
    if (done) return; done = true;
  document.removeEventListener('keydown', onKey, true);
    wrap.remove();
    resolve(v);
  };
  var onKey = function (e) {
    if (e.key === 'Escape') { e.preventDefault(); finish(false); }
    else if (e.key === 'Enter' && document.activeElement === ok) finish(true);
  };
  ok.onclick = function () { finish(true); };
  cancel.onclick = function () { finish(false); };
  wrap.onclick = function (e) { if (e.target === wrap) finish(false); };
  row.appendChild(ok); row.appendChild(cancel);
  box.appendChild(title); box.appendChild(row);
  wrap.appendChild(box);
  document.addEventListener('keydown', onKey, true);
  document.body.appendChild(wrap);
  setTimeout(function () { cancel.focus(); }, 60);
  });
}

// ---------------------------------------------------------------------------
// 模块实例装配
// ---------------------------------------------------------------------------

function buildModules() {
  var host = makeHost();
  if (app.outlineOnly) {
    app.outline = buildOutline(host);
    return;
  }
  if (MM.Canvas && typeof MM.Canvas.create === 'function' && app.els.canvasHost) {
    try { app.canvas = MM.Canvas.create(app.els.canvasHost, host); }
    catch (e) { app.canvas = null; toast(String(e.message || e)); }
  }
  if (MM.Inspector && typeof MM.Inspector.create === 'function' && app.els.propPanel) {
    try { app.inspector = MM.Inspector.create(app.els.propPanel, host); }
    catch (e) { app.inspector = null; toast(String(e.message || e)); }
  }
  app.outline = buildOutline(host);
  if (MM.AI && typeof MM.AI.create === 'function' && app.els.aiPanel) {
    try { app.ai = MM.AI.create(app.els.aiPanel, host); }
    catch (e) { app.ai = null; toast(String(e.message || e)); }
  }
}

function buildOutline(host) {
  var container = app.els.outlinePanel;
  if (!container) return null;
  if (MM.Inspector && typeof MM.Inspector.createOutline === 'function') {
    try { return MM.Inspector.createOutline(container, host); }
    catch (e) { /* fall through to local outline */ }
  }
  if (MM.Inspector && typeof MM.Inspector.renderOutline === 'function') {
    return {
      render: function () { try { MM.Inspector.renderOutline(container, host); } catch (e) {} },
      destroy: function () { container.innerHTML = ''; }
    };
  }
  // 本地兜底大纲：简单缩进树，点击选中并聚焦。
  var state = { open: true };
  function renderFallback() {
    if (!app.map || !hasCore()) { container.innerHTML = '<div class="mm-outline__empty">' + escHtml(t('railEmpty')) + '</div>'; return; }
    var tree = MM.core.treeOf(app.map, rootId());
    if (!tree) { container.innerHTML = ''; return; }
    var html = '<div class="mm-outline">';
    (function walk(node, depth) {
      var hasChildren = node.children && node.children.length;
      html += '<div class="mm-outline__item" data-nodeid="' + escHtml(node.id) + '" style="padding-left:' + (10 + depth * 14) + 'px">' +
        '<span class="mm-outline__dot"></span>' + escHtml(node.text || '') + '</div>';
      if (state.open && hasChildren) node.children.forEach(function (c) { walk(c, depth + 1); });
    })(tree, 0);
    html += '</div>';
    container.innerHTML = html;
  }
  container.addEventListener('click', function (ev) {
    var item = ev.target.closest ? ev.target.closest('[data-nodeid]') : null;
    if (!item) return;
    var id = item.getAttribute('data-nodeid');
    host.setSelection({ nodes: [id], edges: [], primary: id });
    host.focusNode(id);
  });
  return { render: renderFallback, destroy: function () { container.innerHTML = ''; } };
}

// ---------------------------------------------------------------------------
// 骨架渲染
// ---------------------------------------------------------------------------

function renderSkeleton() {
  var root = app.rootEl;
  if (app.outlineOnly) {
    root.classList.add('mm-shell', 'mm-shell--outline-only');
    root.classList.remove('mm-rail-open', 'mm-shell--narrow');
    root.innerHTML =
      '<div class="mm-outline-page">' +
      '  <div class="mm-outline-page__bar" data-toolbar></div>' +
      '  <div class="mm-outline-page__body" data-outline-panel></div>' +
      '</div>';
    app.els = {
      toolbar: root.querySelector('[data-toolbar]'),
      outlinePanel: root.querySelector('[data-outline-panel]')
    };
    app.els.outlineWrap = app.els.outlinePanel;
    return;
  }
  root.classList.remove('mm-shell--outline-only');
  root.classList.add('mm-shell');
  root.classList.toggle('mm-rail-open', app.railOpen);
  if (app.mq && app.mq.matches) root.classList.add('mm-shell--narrow');

  root.innerHTML =
    '<div class="mm-rail">' +
    '  <div class="mm-rail__head">' +
    '    <h3 class="mm-rail__title">' + escHtml(t('appTitle')) + '</h3>' +
    '    <button type="button" class="mm-iconbtn" data-rail-new title="' + escHtml(t('newMap')) + '">' + icon('plus') + '</button>' +
    '  </div>' +
    '  <div class="mm-rail__search" data-rail-search-wrap hidden>' +
    '    <input type="text" class="mm-input" data-rail-search placeholder="' + escHtml(t('railSearch')) + '" />' +
    '  </div>' +
    '  <div class="mm-rail__list" data-rail-list></div>' +
    '</div>' +
    '<div class="mm-main">' +
    '  <div class="mm-toolbar" data-toolbar></div>' +
    '  <div class="mm-stage">' +
    '    <div class="mm-canvas-host" id="mm-canvas-host" data-canvas-host></div>' +
    '    <div class="mm-outline-wrap" data-outline-wrap hidden></div>' +
    '  </div>' +
    '  <div class="mm-statusbar" data-statusbar></div>' +
    '</div>' +
    '<div class="mm-side" data-side>' +
    '  <div class="mm-tabs" data-tabs></div>' +
    '  <div class="mm-side__panel mm-side__panel--props" data-prop-panel></div>' +
    '  <div class="mm-side__panel mm-side__panel--outline" data-outline-panel hidden></div>' +
    '  <div class="mm-side__panel mm-side__panel--ai" data-ai-panel hidden></div>' +
    '</div>';

  app.els.rail = root.querySelector('.mm-rail');
  app.els.railList = root.querySelector('[data-rail-list]');
  app.els.railSearchWrap = root.querySelector('[data-rail-search-wrap]');
  app.els.railSearch = root.querySelector('[data-rail-search]');
  app.els.toolbar = root.querySelector('[data-toolbar]');
  app.els.stage = root.querySelector('.mm-stage');
  app.els.canvasHost = root.querySelector('[data-canvas-host]');
  app.els.outlineWrap = root.querySelector('[data-outline-wrap]');
  app.els.side = root.querySelector('[data-side]');
  app.els.tabs = root.querySelector('[data-tabs]');
  app.els.propPanel = root.querySelector('[data-prop-panel]');
  app.els.outlinePanel = root.querySelector('[data-outline-panel]');
  app.els.aiPanel = root.querySelector('[data-ai-panel]');
  app.els.statusbar = root.querySelector('[data-statusbar]');
}

function renderEmpty(reason) {
  var root = app.rootEl;
  root.classList.remove('mm-shell');
  root.innerHTML = '<div class="mm-empty">' +
    '<div class="mm-empty__title">' + escHtml(reason || t('emptySession')) + '</div>' +
  '</div>';
}

function renderLoadError(msg) {
  var root = app.rootEl;
  root.classList.remove('mm-shell');
  root.innerHTML = '<div class="mm-empty">' +
    '<div class="mm-empty__title">' + escHtml(t('railLoadError')) + '</div>' +
    '<div class="mm-empty__hint">' + escHtml(msg || '') + '</div>' +
    '<button type="button" class="btn" data-mm-retry>' + escHtml(t('retry')) + '</button>' +
  '</div>';
  var btn = root.querySelector('[data-mm-retry]');
  if (btn) btn.onclick = function () { load(); };
}

// ---------------------------------------------------------------------------
// 数据装载
// ---------------------------------------------------------------------------

function load() {
  if (!sessionId()) { renderEmpty(t('emptySession')); return Promise.resolve(); }
  renderSkeleton();
  bindEvents();
  renderRailLoading();
  app.els.toolbar.innerHTML = '<div class="mm-toolbar__loading">…</div>';
  if (app.els.statusbar) app.els.statusbar.innerHTML = '';

  var sid = sessionId();
  var pMaps = api('/mindmaps?session=' + encodeURIComponent(sid)).catch(function (e) {
    return { __error: e.message || String(e) };
  });
  var pTeam = api('/team?session=' + encodeURIComponent(sid)).catch(function () {
    return { enabled: false, tasks: [], members: [] };
  });

  return Promise.all([pMaps, pTeam]).then(function (rs) {
    var mapsResp = rs[0];
    var teamResp = rs[1] || {};
  app.tasks = teamResp.tasks || [];
  app.members = teamResp.members || [];

  if (mapsResp && mapsResp.__error) {
    renderLoadError(mapsResp.__error);
    return;
  }

  app.maps = mapsResp.maps || [];
  var activeId = mapsResp.activeMapId || (app.maps.length ? app.maps[0].id : null);

  if (!app.maps.length) {
    // 无导图：自动创建默认导图。有团队任务用 team 模板，否则 blank。
    var template = app.tasks.length ? 'team' : 'blank';
    var title = isZh() ? '团队脑图' : 'Team Map';
    return api('/mindmaps', { method: 'POST', body: { session_id: sid, title: title, template: template } })
      .then(function (resp) {
        app.maps = resp.maps || [];
        app.activeId = resp.activeMapId || (resp.map && resp.map.id);
        app.map = resp.map || null;
        afterLoad();
      })
      .catch(function (e) { renderLoadError(e.message || String(e)); });
  }

  if (mapsResp.map) {
    app.map = mapsResp.map;
    app.activeId = activeId;
  } else if (activeId) {
    return api('/mindmaps/' + encodeURIComponent(activeId) + '?session=' + encodeURIComponent(sid))
      .then(function (resp) {
        app.map = resp.map;
        app.maps = resp.maps || app.maps;
        app.activeId = activeId;
        afterLoad();
      })
      .catch(function (e) { renderLoadError(e.message || String(e)); });
  }
  afterLoad();
  }).catch(function (e) { renderLoadError(e.message || String(e)); });
}

function afterLoad() {
  normalizeState();
  if (!app.canvas) buildModules();
  renderAll({ skipInspector: false });
  maybeFit();
}

// 首次显示某张导图时自动居中适配；之后尊重用户的缩放/平移。
// 容器不可见（宽高为 0，例如团队页停在别的 tab）时不打标记，等 onResize 再试。
function maybeFit() {
  if (!app.map || !app.canvas || typeof app.canvas.fit !== 'function') return;
  if (!app.fitted) app.fitted = {};
  if (app.fitted[app.map.id]) return;
  var host = app.els && app.els.canvasHost;
  var r = host && host.getBoundingClientRect ? host.getBoundingClientRect() : null;
  if (!r || r.width < 80 || r.height < 80) return;
  app.fitted[app.map.id] = true;
  try { app.canvas.fit(); } catch (e) {}
}

function normalizeState() {
  if (!app.map) { app.activeId = null; app.selection = { nodes: [], edges: [], primary: null }; return; }
  if (hasCore() && typeof MM.core.normalizeMap === 'function') {
    try { app.map = MM.core.normalizeMap(app.map); } catch (e) {}
  }
  app.selection = { nodes: selNodeIds(), edges: selEdgeIds(), primary: primaryNodeId() };
}

// ---------------------------------------------------------------------------
// 渲染协调
// ---------------------------------------------------------------------------

function renderAll(opts) {
  if (!app.mounted || !app.rootEl) return;
  opts = opts || {};
  if (app.outlineOnly) {
    renderOutlineToolbar();
    if (app.outline && typeof app.outline.render === 'function') {
      try { app.outline.render(); } catch (e) {}
    }
    return;
  }
  renderRail();
  renderTabs();
  renderToolbar();
  renderStatus();
  if (app.map) {
    if (app.canvas && typeof app.canvas.setData === 'function') {
      try { app.canvas.setData(app.map, getView()); } catch (e) {}
    }
    if (!opts.skipInspector && app.inspector && typeof app.inspector.render === 'function') {
      try { app.inspector.render(); } catch (e) {}
    }
    if (app.outline && typeof app.outline.render === 'function') {
      try { app.outline.render(); } catch (e) {}
    }
  }
  if (app.ai && typeof app.ai.render === 'function') {
    try { app.ai.render(); } catch (e) {}
  }
}

// ---- 左栏导图列表 -----------------------------------------------------------

function renderRailLoading() {
  if (app.els.railList) app.els.railList.innerHTML = '<div class="mm-rail__hint">…</div>';
}

function railFilter() {
  var q = (app.els.railSearch && app.els.railSearch.value || '').trim().toLowerCase();
  if (!q) return app.maps;
  return app.maps.filter(function (m) { return String(m.title || '').toLowerCase().indexOf(q) >= 0; });
}

function renderRail() {
  if (!app.els.railList) return;
  app.els.railSearchWrap.hidden = app.maps.length <= 6;
  var list = railFilter();
  if (!app.maps.length) {
    app.els.railList.innerHTML = '<div class="mm-rail__empty">' + escHtml(t('railEmpty')) + '</div>';
    return;
  }
  if (!list.length) {
    app.els.railList.innerHTML = '<div class="mm-rail__empty">' + escHtml(t('railSearch')) + '</div>';
    return;
  }
  app.els.railList.innerHTML = list.map(function (m) {
    var active = m.id === app.activeId;
    var nodes = m.nodeCount != null ? m.nodeCount : (app.map && app.map.id === m.id ? app.map.nodes.length : 0);
    var rev = m.revision != null ? m.revision : (app.map && app.map.id === m.id ? app.map.revision : 0);
    return '<div class="mm-rail__item' + (active ? ' is-active' : '') + '" data-map-id="' + escHtml(m.id) + '">' +
      '<button type="button" class="mm-rail__item-main" data-map-open="' + escHtml(m.id) + '">' +
        '<span class="mm-rail__label">' + escHtml(m.title || '') + '</span>' +
        '<span class="mm-rail__meta">' + escHtml(nodes + ' · rev ' + rev) + '</span>' +
      '</button>' +
      '<button type="button" class="mm-iconbtn mm-rail__more" data-map-more="' + escHtml(m.id) + '" title="' + escHtml(t('more')) + '">' + icon('more') + '</button>' +
    '</div>';
  }).join('');
}

// ---- 工具栏 ----------------------------------------------------------------

function toolbarBtn(key, iconName, label, action, extra) {
  return '<button type="button" class="mm-tbtn" data-act="' + escHtml(action) + '" title="' + escHtml(label) + '" ' +
    (extra || '') + '>' + icon(iconName) + '<span class="mm-tbtn__label">' + escHtml(label) + '</span></button>';
}

// ---- 简化大纲模式：顶部操作条 ------------------------------------------------

function renderOutlineToolbar() {
  var bar = app.els && app.els.toolbar;
  if (!bar) return;
  if (!app.map) { bar.innerHTML = ''; return; }
  var zh = isZh();
  var m = app.map;
  var mapsHtml = (app.maps || []).map(function (sm) {
    return '<option value="' + escHtml(sm.id) + '"' + (sm.id === app.activeId ? ' selected' : '') + '>' +
      escHtml(sm.title || (zh ? '未命名导图' : 'Untitled')) + '</option>';
  }).join('');
  var primary = primaryNodeId();
  var isRoot = !!primary && primary === rootId();
  var undoCount = (m.undoStack || []).length;
  var redoCount = (m.redoStack || []).length;
  var saveLabel = app.saving ? (zh ? '保存中…' : 'Saving…') : (zh ? '已保存' : 'Saved');
  bar.innerHTML =
    '<div class="mm-obar__group">' +
      '<select class="mm-select" data-act="map-select" title="' + (zh ? '切换导图' : 'Switch map') + '">' + mapsHtml + '</select>' +
      '<button type="button" class="mm-tbtn mm-obar__title" data-act="rename-map" title="' + (zh ? '重命名导图' : 'Rename map') + '">' +
        icon('rename') + '<span>' + escHtml(m.title || (zh ? '未命名导图' : 'Untitled')) + '</span></button>' +
      '<span class="mm-save-state' + (app.saving ? ' is-saving' : ' is-saved') + '">' + escHtml(saveLabel) + ' · rev ' + escHtml(m.revision || 0) + '</span>' +
    '</div>' +
    '<div class="mm-obar__group">' +
      '<button type="button" class="mm-tbtn" data-act="add-child" title="' + (zh ? '添加子节点' : 'Add child') + '">' +
        icon('plus') + '<span class="mm-tbtn__label">' + (zh ? '子节点' : 'Child') + '</span></button>' +
      '<button type="button" class="mm-tbtn" data-act="add-sibling" title="' + (zh ? '添加同级节点' : 'Add sibling') + '"' +
        (isRoot || !primary ? ' disabled' : '') + '>' +
        icon('chevronRight') + '<span class="mm-tbtn__label">' + (zh ? '同级节点' : 'Sibling') + '</span></button>' +
      '<button type="button" class="mm-tbtn" data-act="delete-selection" title="' + (zh ? '删除选中节点' : 'Delete selected') + '"' +
        (primary && !isRoot ? '' : ' disabled') + '>' +
        icon('trash') + '<span class="mm-tbtn__label">' + (zh ? '删除' : 'Delete') + '</span></button>' +
      '<span class="mm-toolbar__sep"></span>' +
      '<button type="button" class="mm-tbtn" data-act="undo" title="' + (zh ? '撤销' : 'Undo') + '"' + (undoCount ? '' : ' disabled') + '>' + icon('undo') + '</button>' +
      '<button type="button" class="mm-tbtn" data-act="redo" title="' + (zh ? '重做' : 'Redo') + '"' + (redoCount ? '' : ' disabled') + '>' + icon('redo') + '</button>' +
      '<button type="button" class="mm-tbtn" data-act="new-map" title="' + (zh ? '新建空白导图' : 'New blank map') + '">' +
        icon('plus') + '<span class="mm-tbtn__label">' + (zh ? '新建导图' : 'New map') + '</span></button>' +
    '</div>';
}

function renderToolbar() {
  if (app.outlineOnly) { renderOutlineToolbar(); return; }
  if (!app.els.toolbar) return;
  if (!app.map) { app.els.toolbar.innerHTML = ''; return; }

  var m = app.map;
  var undoCount = (m.undoStack || []).length;
  var redoCount = (m.redoStack || []).length;
  var statusLabel = app.busyAi ? t('aiBusy') : (app.saving ? t('saving') : t('saved'));
  var statusCls = app.busyAi ? 'is-ai' : (app.saving ? 'is-saving' : 'is-saved');

  var layoutOpts = ['right', 'left', 'both', 'org', 'radial', 'fishbone'].map(function (l) {
    return '<option value="' + l + '"' + (m.layout === l ? ' selected' : '') + '>' + escHtml(l) + '</option>';
  }).join('');

  var html = '';
  // 左：标题 + 保存状态
  html += '<div class="mm-toolbar__group">';
  html += '<button type="button" class="mm-tbtn' + (app.railOpen ? ' is-active' : '') + '" data-act="toggle-rail" title="' + escHtml(isZh() ? '导图列表' : 'Map list') + '">' + icon('rail') + '</button>';
  html += '<button type="button" class="mm-map-title" data-act="rename-map" title="' + escHtml(t('rename')) + '">' + escHtml(m.title || '') + '</button>';
  html += '<span class="mm-save-state ' + statusCls + '" data-save-state>' + escHtml(statusLabel) + ' · rev ' + escHtml(m.revision || 0) + '</span>';
  html += '</div>';

  // 中：编辑操作
  html += '<div class="mm-toolbar__group">';
  html += toolbarBtn('addChild', 'plus', t('addChild'), 'add-child');
  html += toolbarBtn('addSibling', 'chevronRight', t('addSibling'), 'add-sibling');
  html += toolbarBtn('delete', 'trash', t('delete'), 'delete-selection');
  html += '<span class="mm-toolbar__sep"></span>';
  html += '<button type="button" class="mm-tbtn" data-act="undo" title="' + escHtml(t('undo')) + '" ' + (undoCount ? '' : 'disabled') + '>' + icon('undo') + '</button>';
  html += '<button type="button" class="mm-tbtn" data-act="redo" title="' + escHtml(t('redo')) + '" ' + (redoCount ? '' : 'disabled') + '>' + icon('redo') + '</button>';
  html += '<button type="button" class="mm-tbtn" data-act="connect" title="' + escHtml(t('connect')) + '">' + icon('link') + '</button>';
  html += '<span class="mm-toolbar__sep"></span>';
  html += '<button type="button" class="mm-tbtn" data-act="collapse-all" title="' + escHtml(t('collapseAll')) + '">' + icon('collapse') + '</button>';
  html += '<button type="button" class="mm-tbtn" data-act="expand-all" title="' + escHtml(t('expandAll')) + '">' + icon('expand') + '</button>';
  html += '<select class="mm-select" data-act="layout" title="Layout">' + layoutOpts + '</select>';
  html += '<button type="button" class="mm-tbtn" data-act="fit" title="' + escHtml(t('fit')) + '">' + icon('fit') + '</button>';
  html += '</div>';

  // 右：搜索 / 筛选 / 视图 / 面板
  html += '<div class="mm-toolbar__group mm-toolbar__group--right">';
  html += '<div class="mm-search">' +
    '<span class="mm-search__ico">' + icon('search') + '</span>' +
    '<input type="text" class="mm-input" data-search-input placeholder="' + escHtml(t('search')) + '" value="' + escHtml(app.searchQuery) + '" />' +
    '<span class="mm-search__count" data-search-count></span>' +
    '<button type="button" class="mm-iconbtn" data-act="search-prev" title="Prev">' + icon('prev') + '</button>' +
    '<button type="button" class="mm-iconbtn" data-act="search-next" title="Next">' + icon('next') + '</button>' +
  '</div>';
  html += '<button type="button" class="mm-tbtn' + (app.filterOpen ? ' is-active' : '') + '" data-act="filter" title="' + escHtml(t('filter')) + '">' + icon('filter') + '</button>';
  html += '<button type="button" class="mm-tbtn" data-act="present" title="' + escHtml(t('present')) + '">' + icon('present') + '</button>';
  html += '<span class="mm-toolbar__sep"></span>';
  html += '<button type="button" class="mm-tbtn" data-act="import" title="' + escHtml(t('import')) + '">' + icon('import') + '</button>';
  html += '<button type="button" class="mm-tbtn" data-act="export" title="' + escHtml(t('export')) + '">' + icon('export') + '</button>';
  html += '<button type="button" class="mm-tbtn' + (app.activeTab === 'ai' ? ' is-active' : '') + '" data-act="toggle-ai" title="' + escHtml(t('ai')) + '">' + icon('ai') + '</button>';
  html += '<button type="button" class="mm-tbtn' + (app.activeTab === 'outline' ? ' is-active' : '') + '" data-act="toggle-outline" title="' + escHtml(t('outline')) + '">' + icon('outline') + '</button>';
  html += '<button type="button" class="mm-tbtn" data-act="shortcuts" title="' + escHtml(t('shortcuts')) + '">' + icon('help') + '</button>';
  html += '</div>';

  app.els.toolbar.innerHTML = html;

  updateSearchCount();
}

function updateSearchCount() {
  var count = app.els.toolbar && app.els.toolbar.querySelector('[data-search-count]');
  if (!count) return;
  var n = app.searchHits.ids.length;
  if (!app.searchQuery) { count.textContent = ''; return; }
  count.textContent = n ? ((app.searchIdx + 1) + '/' + n) : '0/' + n;
}

// ---- 状态栏 -----------------------------------------------------------------

function renderStatus() {
  if (!app.els.statusbar) return;
  if (!app.map) { app.els.statusbar.innerHTML = ''; return; }
  var stats = hasCore() && typeof MM.core.stats === 'function' ? MM.core.stats(app.map) : {
    nodes: app.map.nodes.length, edges: (app.map.edges || []).length, words: 0, progressAvg: 0
  };
  var sel = selNodeIds();
  var selTxt = sel.length ? (isZh() ? '选中 ' + sel.length + ' 节点' : sel.length + ' selected') : '';
  var zoom = 1;
  if (app.canvas && typeof app.canvas.getViewport === 'function') {
    var v = app.canvas.getViewport();
    if (v && typeof v.zoom === 'number') zoom = v.zoom;
  }
  var parts = [
    escHtml(stats.nodes + ' ' + (isZh() ? '节点' : 'nodes')),
    escHtml(stats.edges + ' ' + (isZh() ? '边' : 'edges')),
    escHtml((stats.words || 0) + ' ' + (isZh() ? '字' : 'words')),
    escHtml((isZh() ? '平均进度 ' : 'avg progress ') + Math.round(stats.progressAvg || 0) + '%'),
    selTxt,
    escHtml(Math.round(zoom * 100) + '%')
  ];
  app.els.statusbar.innerHTML = parts.filter(Boolean).map(function (p) {
    return '<span class="mm-statusbar__item">' + p + '</span>';
  }).join('');
}

// ---- 侧栏 tab ----------------------------------------------------------------

function renderTabs() {
  if (!app.els.tabs) return;
  var tabs = [
    { id: 'props', label: t('tabProps'), icon: 'file' },
    { id: 'outline', label: t('tabOutline'), icon: 'outline' },
    { id: 'ai', label: t('tabAi'), icon: 'ai' }
  ];
  app.els.tabs.innerHTML = tabs.map(function (tb) {
    return '<button type="button" class="mm-tab' + (app.activeTab === tb.id ? ' is-active' : '') + '" data-tab="' + tb.id + '">' +
      icon(tb.icon) + '<span>' + escHtml(tb.label) + '</span></button>';
  }).join('');
  app.els.propPanel.hidden = app.activeTab !== 'props';
  app.els.outlinePanel.hidden = app.activeTab !== 'outline';
  app.els.aiPanel.hidden = app.activeTab !== 'ai';
  if (app.els.outlineWrap) app.els.outlineWrap.hidden = app.activeTab !== 'outline';
}

function setTab(id) {
  app.activeTab = id;
  if (id === 'ai') app.aiOpen = true;
  if (id === 'outline') app.outlineOpen = true;
  renderTabs();
  renderAll({ skipInspector: true });
}

// ---------------------------------------------------------------------------
// 视口
// ---------------------------------------------------------------------------

function getView() {
  return app.viewByMap[app.activeId] || { x: 0, y: 0, zoom: 1 };
}
function setView(v) {
  if (!app.activeId) return;
  app.viewByMap[app.activeId] = v;
}

// ---------------------------------------------------------------------------
// 选中
// ---------------------------------------------------------------------------

function setSelection(sel) {
  sel = sel || {};
  app.selection = {
    nodes: (sel.nodes || []).filter(existsNode),
    edges: (sel.edges || []).filter(existsEdge),
    primary: sel.primary || (sel.nodes && sel.nodes[0]) || null
  };
  if (app.selection.primary && !existsNode(app.selection.primary)) {
    app.selection.primary = app.selection.nodes[0] || null;
  }
  renderToolbar();
  renderStatus();
  if (app.inspector && typeof app.inspector.render === 'function') {
    try { app.inspector.render(); } catch (e) {}
  }
}

// ---------------------------------------------------------------------------
// Ops 提交（乐观更新 + 串行队列 + CAS 重试）
// ---------------------------------------------------------------------------

function isStaleError(e) {
  var msg = String((e && e.message) || e || '').toLowerCase();
  return msg.indexOf('stale revision') >= 0 || msg.indexOf('409') >= 0;
}

var REPLAYABLE_OPS = { update_node: 1, set_position: 1, update_map: 1, clear_positions: 1, add_node: 1 };

function replayable(ops) {
  return ops.every(function (o) { return REPLAYABLE_OPS[o.op]; });
}

// 所有写请求（批量 ops、undo/redo）挂在同一条串行链上。
// 队列内部保存的链永远处于 fulfilled 状态，失败只把 rejection 交给本次调用方，
// 这样一次失败不会让后续编辑静默不提交。
function enqueue(fn) {
  var chain = app.opChain || Promise.resolve();
  var next = chain.then(fn, fn);
  app.opChain = next.then(function () {}, function () {});
  return next;
}

function applyOps(ops, opts) {
  if (!app.map) return Promise.reject(new Error('no map'));
  ops = ops || [];
  if (!ops.length) return Promise.resolve();
  opts = opts || {};

  return enqueue(function () { return doApplyOps(ops, opts); });
}

function doApplyOps(ops, opts) {
  var sid = sessionId();
  var backup = deepClone(app.map);
  var localResult = null;

  // 乐观更新：本地 reducer 成功才直接改内存；失败则等待服务端结果。
  if (hasCore() && typeof MM.core.applyLocalOps === 'function') {
    try {
      localResult = MM.core.applyLocalOps(app.map, ops);
  app.map = localResult.map;
  app.pendingCreated = localResult.created || [];
  app.createdTemp = (localResult.created || []).map(function (c) {
    return { tempId: c.id, parentId: c.parentId, index: c.index, text: c.text };
  });
    } catch (e) {
      localResult = null;
    }
  }

  app.saving = true;
  renderToolbar();

  var payload = {
    session_id: sid,
    expected_revision: backup.revision,
    label: opts.label || '',
    ops: ops
  };

  return api('/mindmaps/' + encodeURIComponent(app.activeId) + '/ops', { method: 'POST', body: payload })
    .then(function (resp) {
      app.saving = false;
      app.map = resp.map || app.map;
      if (resp.maps) app.maps = resp.maps;
  mapTempSelection(resp.created || []);
      app.ignoreSseUntil = Date.now() + 800;
      renderAll({ skipInspector: opts.skipInspector });
      return resp;
    })
    .catch(function (e) {
      app.saving = false;
      if (isStaleError(e)) {
        // 版本过期：先拉最新；可安全重放的 op 重试一次，否则刷新后提示。
        return refreshMap().then(function () {
          if (opts.retry !== false && replayable(ops)) {
            return api('/mindmaps/' + encodeURIComponent(app.activeId) + '/ops', {
              method: 'POST',
              body: { session_id: sid, expected_revision: app.map.revision, label: opts.label || '', ops: ops }
            }).then(function (resp) {
              app.map = resp.map || app.map;
              if (resp.maps) app.maps = resp.maps;
              mapTempSelection(resp.created || []);
              renderAll({ skipInspector: opts.skipInspector });
              return resp;
            });
          }
          toast(isZh() ? '导图已被 AI 或其他窗口修改，已刷新到最新版本' : 'Map was modified elsewhere; refreshed to latest.');
          renderAll({ skipInspector: true });
          return Promise.reject(e);
        });
      }
      // 其它错误：回滚到乐观前状态并提示。
      app.map = backup;
      toast(String((e && e.message) || e));
      renderAll({ skipInspector: true });
      return Promise.reject(e);
    });
}

function mapTempSelection(serverCreated) {
  if (!serverCreated.length) { normalizeState(); return; }
  var mapping = {};
  app.createdTemp.forEach(function (loc) {
    var hit = serverCreated.find(function (s) {
      var pid = s.parentId != null ? s.parentId : s.parent_id;
      return pid === loc.parentId && s.index === loc.index && s.text === loc.text;
    });
    if (hit) mapping[loc.tempId] = hit.id;
  });
  app.selection.nodes = app.selection.nodes.map(function (id) { return mapping[id] || id; }).filter(existsNode);
  if (app.selection.primary && mapping[app.selection.primary]) app.selection.primary = mapping[app.selection.primary];
  normalizeState();
}

function refreshMap() {
  if (!app.activeId) return Promise.resolve();
  return api('/mindmaps/' + encodeURIComponent(app.activeId) + '?session=' + encodeURIComponent(sessionId()))
    .then(function (resp) {
      app.map = resp.map || app.map;
      if (resp.maps) app.maps = resp.maps;
      normalizeState();
      return resp;
    })
    .catch(function () {});
}

function doUndoRedo(kind) {
  if (!app.map) return Promise.resolve();
  app.saving = true; renderToolbar();
  var retried = false;
  function run() {
    return api('/mindmaps/' + encodeURIComponent(app.activeId) + '/' + kind, {
      method: 'POST', body: { session_id: sessionId(), expected_revision: app.map.revision }
    }).then(function (resp) {
      app.saving = false;
      app.map = resp.map || app.map;
      if (resp.maps) app.maps = resp.maps;
      normalizeState();
      renderAll();
      return resp;
    }).catch(function (e) {
      if (isStaleError(e) && !retried) {
        retried = true;
        return refreshMap().then(function () { return run(); });
      }
      app.saving = false;
      renderToolbar();
      toast(String((e && e.message) || e));
      return null;
    });
  }
  return run();
}

function undo() {
  return enqueue(function () { return doUndoRedo('undo'); });
}

function redo() {
  return enqueue(function () { return doUndoRedo('redo'); });
}

// ---------------------------------------------------------------------------
// 节点操作
// ---------------------------------------------------------------------------

function siblingsOf(nodeId) {
  var node = nodeById(nodeId);
  if (!node) return { list: [], index: -1, parentId: null };
  var list = hasCore() && MM.core.childrenOf ? MM.core.childrenOf(app.map, node.parentId || rootId()) : [];
  var index = list.findIndex(function (n) { return n.id === nodeId; });
  return { list: list, index: index, parentId: node.parentId || rootId() };
}

function addChild(nodeId) {
  var target = nodeId || primaryNodeId() || rootId();
  if (!target) return;
  var text = isZh() ? '新节点' : 'New node';
  applyOps([{ op: 'add_node', parent_id: target, text: text }], { label: t('addChild') })
    .then(function (resp) {
      var created = resp && resp.created && resp.created[0];
      if (created) {
        setSelection({ nodes: [created.id], edges: [], primary: created.id });
        editNode(created.id);
      }
    }).catch(function () {});
}

function addSibling(nodeId) {
  var current = nodeId || primaryNodeId();
  if (!current) { addChild(); return; }
  var sib = siblingsOf(current);
  var node = nodeById(current);
  if (!node) return;
  var text = isZh() ? '同级节点' : 'Sibling';
  applyOps([{
    op: 'add_node',
    parent_id: sib.parentId,
    index: sib.index + 1,
    text: text
  }], { label: t('addSibling') })
    .then(function (resp) {
      var created = resp && resp.created && resp.created[0];
      if (created) {
        setSelection({ nodes: [created.id], edges: [], primary: created.id });
        editNode(created.id);
      }
    }).catch(function () {});
}

function editNode(id) {
  if (app.canvas && typeof app.canvas.editNode === 'function') {
    try { app.canvas.editNode(id); return; } catch (e) {}
  }
  if (app.outline && typeof app.outline.editNode === 'function') {
    try { app.outline.editNode(id); } catch (e) {}
  }
}

function deleteSelection() {
  var nodeIds = selNodeIds();
  var edgeIds = selEdgeIds();
  if (!nodeIds.length && !edgeIds.length) return;
  var ops = [];
  var label = t('delete');
  var nodeCount = 0;
  if (hasCore() && MM.core.descendantsOf) {
    nodeIds.forEach(function (id) {
      var d = MM.core.descendantsOf(app.map, id);
      nodeCount += (d ? d.length : 0) + 1;
    });
  } else { nodeCount = nodeIds.length; }

  var msg = nodeIds.length
    ? (isZh() ? ('将删除 ' + nodeCount + ' 个节点（含子节点）及其连线，确定？') : 'Delete ' + nodeCount + ' node(s) with children?')
    : (isZh() ? '删除选中连线？' : 'Delete selected edge(s)?');

  confirmBox(msg, { danger: true }).then(function (ok) {
    if (!ok) return;
  nodeIds.forEach(function (id) { ops.push({ op: 'delete_node', node_id: id, cascade: true }); });
  edgeIds.forEach(function (id) { ops.push({ op: 'delete_edge', edge_id: id }); });
  applyOps(ops, { label: label }).catch(function () {});
  });
}

// ---- 剪贴板 -----------------------------------------------------------------

function subtreeTree(nodeId) {
  if (hasCore() && MM.core.treeOf) return MM.core.treeOf(app.map, nodeId);
  var node = nodeById(nodeId);
  if (!node) return null;
  return { id: node.id, text: node.text, note: node.note || '', children: [] };
}

function copySelection() {
  var id = primaryNodeId();
  if (!id) { toast(isZh() ? '先选中节点' : 'Select a node first'); return; }
  var tree = subtreeTree(id);
  app.clipboard = { tree: tree, copiedAt: Date.now() };
  // 同步复制分支 Markdown 到系统剪贴板。
  var md = '';
  if (hasCore() && MM.core.copyBranchMarkdown) md = MM.core.copyBranchMarkdown(app.map, id);
  if (md) writeClipboard(md);
  toast(isZh() ? '已复制节点' : 'Node copied');
}

function cutSelection() {
  var id = primaryNodeId();
  if (!id) return;
  copySelection();
  var ops = selNodeIds().map(function (n) { return { op: 'delete_node', node_id: n, cascade: true }; });
  applyOps(ops, { label: t('delete') }).catch(function () {});
}

function duplicateSelection() {
  var id = primaryNodeId();
  if (!id) return;
  var tree = subtreeTree(id);
  if (!tree) return;
  var sib = siblingsOf(id);
  pasteTree(tree, sib.parentId, sib.index + 1, true);
}

function pasteClipboard() {
  if (!app.clipboard || !app.clipboard.tree) { toast(isZh() ? '剪贴板为空' : 'Clipboard is empty'); return; }
  var id = primaryNodeId();
  var parentId = id || rootId();
  pasteTree(app.clipboard.tree, parentId, null, false);
}

function pasteTree(tree, parentId, insertIndex) {
  // 递归构造 ops：先放根节点，子节点挂到上一步创建的临时节点下。客户端分配临时
  // id 并在 parent_id 中引用；服务端返回 created 后按位置/文本映射回真实 id。
  var ops = [];
  var seq = 0;
  function build(node, pid, idx) {
    var lid = 't-' + (++seq);
    var op = { op: 'add_node', id: lid, parent_id: pid, text: node.text || '' };
    if (node.note != null) op.note = node.note;
    if (node.icon != null) op.icon = node.icon;
    if (node.color != null) op.color = node.color;
    if (node.status != null) op.status = node.status;
    if (node.priority != null) op.priority = node.priority;
    if (node.progress != null) op.progress = node.progress;
    if (node.tags) op.tags = node.tags;
    if (node.assignee != null) op.assignee = node.assignee;
    if (node.link != null) op.link = node.link;
    if (idx != null) op.index = idx;
    ops.push(op);
    (node.children || []).forEach(function (c) { build(c, lid, null); });
  }
  build(tree, parentId, insertIndex);
  applyOps(ops, { label: isZh() ? '粘贴节点' : 'Paste' })
    .then(function (resp) {
      var created = resp && resp.created;
      if (created && created.length) {
        var last = created[created.length - 1];
        setSelection({ nodes: [last.id], edges: [], primary: last.id });
        if (app.canvas && typeof app.canvas.focusNode === 'function') app.canvas.focusNode(last.id);
      }
    }).catch(function () {});
}

// ---- 同级移动 / 升级 / 降级 --------------------------------------------------

function moveSibling(id, dir) {
  var sib = siblingsOf(id);
  if (!sib.list.length) return;
  var targetIndex = dir === 'up' ? sib.index - 1 : sib.index + 1;
  if (targetIndex < 0 || targetIndex >= sib.list.length) return;
  var target = sib.list[targetIndex];
  applyOps([
    { op: 'move_node', node_id: id, new_parent_id: sib.parentId, index: targetIndex },
    { op: 'move_node', node_id: target.id, new_parent_id: sib.parentId, index: sib.index }
  ], { label: 'move' }).catch(function () {});
}

function indent(id) {
  var node = nodeById(id);
  if (!node || !node.parentId) return;
  var sib = siblingsOf(id);
  if (sib.index <= 0) return;
  var prev = sib.list[sib.index - 1];
  applyOps([{ op: 'move_node', node_id: id, new_parent_id: prev.id }], { label: 'indent' }).catch(function () {});
}

function outdent(id) {
  var node = nodeById(id);
  if (!node || !node.parentId) return;
  var parent = nodeById(node.parentId);
  if (!parent || !parent.parentId) return; // 根的子节点不可降级
  var grand = parent.parentId;
  var parentSib = siblingsOf(parent.id);
  applyOps([{
    op: 'move_node',
    node_id: id,
    new_parent_id: grand,
    index: parentSib.index + 1
  }], { label: 'outdent' }).catch(function () {});
}

function focusNode(id) {
  if (id && existsNode(id)) {
    setSelection({ nodes: [id], edges: [], primary: id });
  }
  if (app.canvas && typeof app.canvas.focusNode === 'function') {
    try { app.canvas.focusNode(id); } catch (e) {}
  }
}

function focusSearch() {
  var input = app.els.toolbar && app.els.toolbar.querySelector('[data-search-input]');
  if (input) input.focus();
}

// ---------------------------------------------------------------------------
// 团队任务
// ---------------------------------------------------------------------------

function createTaskFromNode(nodeId) {
  var node = nodeById(nodeId || primaryNodeId());
  if (!node) return;
  var sid = sessionId();
  var body = {
    session_id: sid,
    subject: node.text || '',
    description: node.note || '',
    write_scopes: node.tags || [],
    blocked_by: []
  };
  function createTask() {
    return api('/team/tasks', { method: 'POST', body: body });
  }
  createTask().then(function (resp) {
    var task = resp && resp.task;
    if (!task) throw new Error('no task');
    return applyOps([{ op: 'update_node', node_id: node.id, task_id: task.id }], { label: 'bind task' })
      .then(function () { refreshTeam(); toast(isZh() ? '已创建并绑定任务' : 'Task created and linked'); });
  }).catch(function (e) {
    var msg = String((e && e.message) || e);
    // 团队未开启：自动尝试开启后重试一次。
    if (/enabled|team/i.test(msg)) {
      api('/team/mode', { method: 'POST', body: { session_id: sid, enabled: true } })
        .then(createTask).then(function (resp) {
          var task = resp && resp.task;
          if (!task) return;
          return applyOps([{ op: 'update_node', node_id: node.id, task_id: task.id }], { label: 'bind task' })
            .then(function () { refreshTeam(); toast(isZh() ? '已创建并绑定任务' : 'Task created and linked'); });
        }).catch(function (e2) {
          toast(String((e2 && e2.message) || e2));
        });
    } else {
      toast(msg);
    }
  });
}

function refreshTeam() {
  if (!sessionId()) return Promise.resolve();
  return api('/team?session=' + encodeURIComponent(sessionId())).then(function (resp) {
    app.tasks = resp.tasks || [];
    app.members = resp.members || [];
    renderStatus();
    if (app.canvas && typeof app.canvas.setData === 'function' && app.map) {
      try { app.canvas.setData(app.map, getView()); } catch (e) {}
    }
  }).catch(function () {});
}

// ---------------------------------------------------------------------------
// AI 编辑
// ---------------------------------------------------------------------------

function aiEdit(payload) {
  if (!app.map) return Promise.reject(new Error('no map'));
  var body = {
    session_id: sessionId(),
    instruction: payload.instruction || '',
    node_id: payload.nodeId || primaryNodeId() || null,
    action: payload.action || 'custom'
  };
  return api('/mindmaps/' + encodeURIComponent(app.activeId) + '/ai', { method: 'POST', body: body })
    .then(function (resp) {
      app.busyAi = true;
      if (app.ai && typeof app.ai.setBusy === 'function') app.ai.setBusy(true, { label: payload.action || payload.instruction });
      renderToolbar();
      return resp;
    });
}

function toggleAiPanel() {
  if (app.activeTab === 'ai') setTab('props'); else setTab('ai');
}
function toggleOutline() {
  if (app.activeTab === 'outline') setTab('props'); else setTab('outline');
}

// ---------------------------------------------------------------------------
// 导图管理
// ---------------------------------------------------------------------------

function openMap(id) {
  if (!id || id === app.activeId) return Promise.resolve();
  // 保存当前视口。
  if (app.canvas && typeof app.canvas.getViewport === 'function') {
    app.viewByMap[app.activeId] = app.canvas.getViewport();
  }
  return api('/mindmaps/' + encodeURIComponent(id) + '?session=' + encodeURIComponent(sessionId()))
    .then(function (resp) {
      app.activeId = id;
      app.map = resp.map;
      if (resp.maps) app.maps = resp.maps;
      resetTransient();
      normalizeState();
      renderAll();
      maybeFit();
    })
    .catch(function (e) { toast(String((e && e.message) || e)); });
}

function resetTransient() {
  app.selection = { nodes: [], edges: [], primary: null };
  app.searchQuery = '';
  app.searchHits = { ids: [], hits: [] };
  app.searchIdx = -1;
  app.filter = { status: '', priority: '', tag: '', assignee: '', taskOnly: false };
}

function createMap(template, title) {
  return api('/mindmaps', { method: 'POST', body: {
    session_id: sessionId(), title: title || '', template: template || 'blank'
  }}).then(function (resp) {
    app.maps = resp.maps || [];
    app.activeId = resp.activeMapId || (resp.map && resp.map.id);
    app.map = resp.map || null;
    resetTransient();
    normalizeState();
    renderAll();
    maybeFit();
    return resp;
  });
}

function renameMap(id, name) {
  id = id || app.activeId;
  var clean = String(name || '').trim().slice(0, 120);
  if (!clean || !id) return;
  if (id !== app.activeId) {
    api('/mindmaps/' + encodeURIComponent(id), {
      method: 'PATCH', body: { session_id: sessionId(), title: clean }
    }).then(function (resp) {
      app.maps = (resp && resp.maps) || app.maps;
      var s = app.maps.find(function (m) { return m.id === id; });
      if (s) s.title = clean;
      renderRail();
    }).catch(function (e) { toast(String((e && e.message) || e)); });
    return;
  }
  applyOps([{ op: 'update_map', title: clean }], { label: t('rename') }).catch(function () {});
}

function duplicateMap(id) {
  api('/mindmaps/' + encodeURIComponent(id) + '/duplicate', { method: 'POST', body: { session_id: sessionId() } })
    .then(function (resp) {
      app.maps = resp.maps || app.maps;
      app.activeId = resp.activeMapId || (resp.map && resp.map.id);
      app.map = resp.map || null;
      resetTransient();
      normalizeState();
      renderAll();
    }).catch(function (e) { toast(String((e && e.message) || e)); });
}

function deleteMap(id) {
  var summary = app.maps.find(function (m) { return m.id === id; });
  var msg = isZh()
    ? ('删除导图「' + (summary && summary.title || '') + '」？此操作不可恢复。')
    : 'Delete mindmap "' + (summary && summary.title || '') + '"? This cannot be undone.';
  confirmBox(msg, { danger: true }).then(function (ok) {
    if (!ok) return;
    var rev = summary && summary.revision;
    api('/mindmaps/' + encodeURIComponent(id) + '?session=' + encodeURIComponent(sessionId()) +
      (rev != null ? '&expected_revision=' + encodeURIComponent(rev) : ''), { method: 'DELETE' })
      .then(function (resp) {
        app.maps = resp.maps || app.maps.filter(function (m) { return m.id !== id; });
        if (app.activeId === id) {
          var next = app.maps[0];
          if (next) return openMap(next.id);
          app.activeId = null; app.map = null;
          renderAll();
        }
      }).catch(function (e) { toast(String((e && e.message) || e)); });
  });
}

function fromTeam() {
  api('/mindmaps/from-team', { method: 'POST', body: { session_id: sessionId() } })
    .then(function (resp) {
      app.maps = resp.maps || app.maps;
      app.activeId = resp.activeMapId || (resp.map && resp.map.id);
      app.map = resp.map || null;
      resetTransient();
      normalizeState();
      renderAll();
      toast(isZh() ? '已从团队任务生成导图' : 'Generated from team tasks');
    }).catch(function (e) { toast(String((e && e.message) || e)); });
}

// ---------------------------------------------------------------------------
// 搜索与筛选
// ---------------------------------------------------------------------------

function runSearch() {
  if (!app.map || !hasCore()) return;
  var q = app.searchQuery.trim();
  if (!q) {
    app.searchHits = { ids: [], hits: [] };
    app.searchIdx = -1;
    highlightSearch();
    updateSearchCount();
    return;
  }
  var res = MM.core.searchNodes(app.map, q, app.filter) || { ids: [], hits: [] };
  app.searchHits = res;
  app.searchIdx = res.ids.length ? 0 : -1;
  highlightSearch();
  updateSearchCount();
  if (app.searchIdx >= 0) focusNode(res.ids[0]);
}

var debouncedSearch = debounce(runSearch, 200);

function highlightSearch() {
  if (!app.canvas) return;
  var ids = app.searchHits.ids || [];
  if (typeof app.canvas.setHighlight === 'function') {
    try { app.canvas.setHighlight({ ids: ids, query: app.searchQuery, dim: ids.length > 0 }); } catch (e) {}
  }
}

function jumpSearch(dir) {
  var n = app.searchHits.ids.length;
  if (!n) return;
  app.searchIdx = (app.searchIdx + dir + n) % n;
  focusNode(app.searchHits.ids[app.searchIdx]);
  updateSearchCount();
}

function applyFilter() {
  runSearch();
  renderToolbar();
}

function unique(arr) {
  var seen = {}, out = [];
  arr.forEach(function (v) { if (v && !seen[v]) { seen[v] = 1; out.push(v); } });
  return out;
}

function openFilterMenu(x, y) {
  closeMenu();
  if (!app.map) return;
  var f = app.filter;
  var tags = [], assignees = [];
  (app.map.nodes || []).forEach(function (n) {
    (n.tags || []).forEach(function (tg) { tags.push(tg); });
    if (n.assignee) assignees.push(n.assignee);
  });
  var opts = { tags: unique(tags), assignees: unique(assignees) };
  var statuses = ['none', 'todo', 'doing', 'done', 'blocked'];
  var priorities = ['none', 'low', 'medium', 'high', 'urgent'];

  function sel(name, val, list) {
    return '<select class="mm-select" data-filter="' + name + '">' +
      '<option value="">' + escHtml(isZh() ? '全部' : 'All') + '</option>' +
      list.map(function (v) {
        return '<option value="' + escHtml(v) + '"' + (val === v ? ' selected' : '') + '>' + escHtml(v) + '</option>';
      }).join('') + '</select>';
  }

  var wrap = el('div', 'mm-menu mm-filter');
  wrap.innerHTML =
    '<div class="mm-filter__row"><span>' + escHtml(isZh() ? '状态' : 'Status') + '</span>' + sel('status', f.status, statuses) + '</div>' +
    '<div class="mm-filter__row"><span>' + escHtml(isZh() ? '优先级' : 'Priority') + '</span>' + sel('priority', f.priority, priorities) + '</div>' +
    '<div class="mm-filter__row"><span>' + escHtml(isZh() ? '负责人' : 'Assignee') + '</span>' + sel('assignee', f.assignee, opts.assignees) + '</div>' +
    '<div class="mm-filter__row"><span>' + escHtml(isZh() ? '标签' : 'Tag') + '</span>' + sel('tag', f.tag, opts.tags) + '</div>' +
    '<label class="mm-filter__row mm-radio"><input type="checkbox" data-filter="taskOnly"' + (f.taskOnly ? ' checked' : '') + '>' +
      escHtml(isZh() ? '仅关联任务' : 'Linked tasks only') + '</label>' +
    '<div class="mm-filter__row mm-filter__actions">' +
      '<button type="button" class="btn ghost" data-filter-clear>' + escHtml(isZh() ? '清除' : 'Clear') + '</button>' +
    '</div>';

  document.body.appendChild(wrap);
  var r = wrap.getBoundingClientRect();
  wrap.style.left = clamp(x, 4, window.innerWidth - r.width - 4) + 'px';
  wrap.style.top = clamp(y, 4, window.innerHeight - r.height - 4) + 'px';
  app.filterEl = wrap;

  wrap.addEventListener('change', function (e) {
    var c = e.target;
    var key = c.getAttribute && c.getAttribute('data-filter');
    if (!key) return;
    if (key === 'taskOnly') f.taskOnly = c.checked;
    else f[key] = c.value;
    app.filterOpen = true;
    runSearch();
  });
  wrap.querySelector('[data-filter-clear]').onclick = function () {
    app.filter = { status: '', priority: '', tag: '', assignee: '', taskOnly: false };
    closeMenu();
    renderToolbar();
    runSearch();
  };
  setTimeout(function () {
    document.addEventListener('pointerdown', onFilterOutside, true);
  }, 0);
}

function onFilterOutside(e) {
  if (app.filterEl && !app.filterEl.contains(e.target)) closeMenu();
}

// ---------------------------------------------------------------------------
// 导入 / 导出
// ---------------------------------------------------------------------------

function downloadBlob(name, blob) {
  var url = URL.createObjectURL(blob);
  var a = el('a');
  a.href = url;
  a.download = name;
  document.body.appendChild(a);
  a.click();
  setTimeout(function () { a.remove(); URL.revokeObjectURL(url); }, 300);
}

function downloadText(name, text, mime) {
  downloadBlob(name, new Blob([text], { type: (mime || 'text/plain') + ';charset=utf-8' }));
}

function writeClipboard(text) {
  if (typeof navigator !== 'undefined' && navigator.clipboard && navigator.clipboard.writeText) {
    navigator.clipboard.writeText(text).catch(function () {});
  }
}

function exportMap(kind, mapOverride) {
  var map = mapOverride || app.map;
  if (!map) return;
  var base = safeFileName(map.title);
  switch (kind) {
    case 'json':
      downloadText(base + '.json', JSON.stringify(map, null, 2), 'application/json');
      break;
    case 'markdown':
      if (hasCore() && MM.core.markdownOf) downloadText(base + '.md', MM.core.markdownOf(map), 'text/markdown');
      break;
    case 'opml':
      if (hasCore() && MM.core.toOpml) downloadText(base + '.opml', MM.core.toOpml(map), 'text/xml');
      break;
    case 'svg':
      if (!mapOverride && app.canvas && typeof app.canvas.exportSvg === 'function') {
        downloadText(base + '.svg', app.canvas.exportSvg(), 'image/svg+xml');
      }
      break;
    case 'png':
      if (!mapOverride) exportPng(base);
      break;
    case 'copy-md':
      if (hasCore() && MM.core.markdownOf) writeClipboard(MM.core.markdownOf(map));
      toast(isZh() ? 'Markdown 已复制' : 'Markdown copied');
      break;
  }
}

function exportPng(base) {
  if (!app.canvas || typeof app.canvas.exportSvg !== 'function') return;
  var svg = app.canvas.exportSvg();
  var blob = new Blob([svg], { type: 'image/svg+xml;charset=utf-8' });
  var url = URL.createObjectURL(blob);
  var img = new Image();
  img.onload = function () {
    var scale = 2;
    var w = img.width || 800, h = img.height || 600;
  var canvas = document.createElement('canvas');
  canvas.width = w * scale; canvas.height = h * scale;
  var ctx2d = canvas.getContext('2d');
  ctx2d.fillStyle = '#ffffff';
  ctx2d.fillRect(0, 0, canvas.width, canvas.height);
  ctx2d.drawImage(img, 0, 0, canvas.width, canvas.height);
  URL.revokeObjectURL(url);
  canvas.toBlob(function (b) { if (b) downloadBlob(base + '.png', b); }, 'image/png');
  };
  img.onerror = function () { URL.revokeObjectURL(url); toast(isZh() ? 'PNG 导出失败' : 'PNG export failed'); };
  img.src = url;
}

function parseImportText(text) {
  var raw = String(text || '').trim();
  if (!raw) return null;
  // JSON：完整 map / {tree} / 节点数组
  if (raw.charAt(0) === '{' || raw.charAt(0) === '[') {
    var data;
    try { data = JSON.parse(raw); } catch (e) { return null; }
    if (Array.isArray(data)) return { tree: { text: 'root', children: data } };
    if (data.tree) return { tree: data.tree, title: data.title };
    if (data.nodes) {
      var tree = hasCore() && MM.core.treeOf ? MM.core.treeOf(MM.core.normalizeMap(data), data.rootId) : null;
      return { tree: tree || { text: data.title || 'root', children: [] }, title: data.title };
    }
    return { tree: data };
  }
  // OPML
  if (raw.charAt(0) === '<' && /<opml|<outline/i.test(raw)) {
    if (hasCore() && MM.core.fromOpml) {
      var tree = MM.core.fromOpml(raw);
      return { tree: tree || { text: 'root', children: [] } };
    }
    return null;
  }
  // Markdown / 纯文本大纲
  if (hasCore() && MM.core.parseMarkdownOutline) {
    var parsed = MM.core.parseMarkdownOutline(raw);
    if (parsed) {
      if (Array.isArray(parsed)) return { tree: { text: parsed[0] ? parsed[0].text : 'root', children: parsed } };
      return { tree: parsed.tree || parsed, title: parsed.title };
    }
  }
  return null;
}

function applyImport(parsed, target) {
  if (!parsed || !parsed.tree) { toast(isZh() ? '无法识别内容格式' : 'Unrecognized content'); return; }
  var tree = parsed.tree;
  if (target === 'new') {
    createMap('blank', parsed.title || safeFileName(app.map && app.map.title) || '导入导图').then(function () {
      return applyOps([{ op: 'set_tree', keep_root: true, tree: tree }], { label: 'import' });
    }).catch(function () {});
  } else {
    var ops = [{ op: 'set_tree', keep_root: true, tree: tree }];
    if (parsed.title) ops.push({ op: 'update_map', title: parsed.title });
    applyOps(ops, { label: 'import' }).catch(function () {});
  }
}

// ---------------------------------------------------------------------------
// 弹层（通用）
// ---------------------------------------------------------------------------

function openModal(opts) {
  var wrap = el('div', 'mm-modal-wrap');
  var box = el('div', 'mm-modal mm-modal--card');
  box.innerHTML =
    '<div class="mm-modal__head"><h3 class="mm-modal__title"></h3>' +
    '<button type="button" class="mm-iconbtn" data-modal-close>' + icon('close') + '</button></div>' +
    '<div class="mm-modal__body"></div>' +
    '<div class="mm-modal__row" data-modal-row></div>';
  box.querySelector('.mm-modal__title').textContent = opts.title || '';
  var body = box.querySelector('.mm-modal__body');
  if (opts.body) body.innerHTML = opts.body;
  var row = box.querySelector('[data-modal-row]');
  (opts.buttons || []).forEach(function (b) {
    var btn = el('button', 'btn ' + (b.cls || ''), b.label);
  btn.onclick = function () {
      if (b.onClick && b.onClick(close, body) === false) return;
      close();
    };
    row.appendChild(btn);
  });
  function close() {
    wrap.remove();
    document.removeEventListener('keydown', onKey, true);
    var i = app.modals.indexOf(handle);
    if (i >= 0) app.modals.splice(i, 1);
  }
  function onKey(e) { if (e.key === 'Escape') close(); }
  wrap.appendChild(box);
  wrap.addEventListener('click', function (e) { if (e.target === wrap) close(); });
  document.addEventListener('keydown', onKey, true);
  document.body.appendChild(wrap);
  var handle = { close: close, body: body, wrap: wrap, box: box };
  app.modals.push(handle);
  return handle;
}

// ---- 新建导图弹窗 ------------------------------------------------------------

function openNewMapModal() {
  var templates = [
    { id: 'blank', zh: '空白', en: 'Blank', desc: isZh() ? '从空白画布开始' : 'Start from scratch' },
    { id: 'team', zh: '团队', en: 'Team', desc: isZh() ? '团队任务与分工' : 'Team tasks & roles' },
    { id: 'project', zh: '项目', en: 'Project', desc: isZh() ? '目标 / 里程碑 / 风险' : 'Goals / milestones / risks' },
    { id: 'study', zh: '学习', en: 'Study', desc: isZh() ? '知识框架与要点' : 'Knowledge outline' },
    { id: 'meeting', zh: '会议', en: 'Meeting', desc: isZh() ? '议题与决议' : 'Agenda & decisions' },
    { id: 'brainstorm', zh: '头脑风暴', en: 'Brainstorm', desc: isZh() ? '自由发散想法' : 'Free-form ideas' }
  ];
  var html = '<label class="mm-field"><span>' + escHtml(isZh() ? '标题' : 'Title') + '</span>' +
    '<input type="text" class="mm-input" data-modal-title placeholder="' + escHtml(isZh() ? '未命名导图' : 'Untitled') + '"></label>' +
    '<div class="mm-templates">' +
    templates.map(function (tp) {
      return '<button type="button" class="mm-tpl' + (tp.id === 'blank' ? ' is-active' : '') + '" data-tpl="' + tp.id + '">' +
        '<b>' + escHtml(isZh() ? tp.zh : tp.en) + '</b><span>' + escHtml(tp.desc) + '</span></button>';
    }).join('') + '</div>';
  var modal = openModal({
    title: t('newMap'),
    body: html,
    buttons: [
      { label: isZh() ? '取消' : 'Cancel', cls: 'ghost' },
      {
        label: isZh() ? '创建' : 'Create', cls: 'primary',
        onClick: function () {
          var title = modal.body.querySelector('[data-modal-title]').value;
          var tpl = modal.body.querySelector('.mm-tpl.is-active');
          createMap(tpl ? tpl.getAttribute('data-tpl') : 'blank', title);
        }
      }
    ]
  });
  modal.body.querySelectorAll('.mm-tpl').forEach(function (btn) {
    btn.onclick = function () {
      modal.body.querySelectorAll('.mm-tpl').forEach(function (b) { b.classList.remove('is-active'); });
      btn.classList.add('is-active');
    };
  });
}

// ---- 导入弹窗 ----------------------------------------------------------------

function openImportModal() {
  var html =
    '<div class="mm-field"><span>' + escHtml(isZh() ? '粘贴 Markdown / OPML / JSON 文本' : 'Paste Markdown / OPML / JSON') + '</span>' +
    '<textarea class="mm-input" data-modal-import-text rows="8" spellcheck="false"></textarea></div>' +
    '<div class="mm-field"><span>' + escHtml(isZh() ? '或选择文件（.json/.md/.txt/.opml/.xml）' : 'Or choose a file (.json/.md/.txt/.opml/.xml)') + '</span>' +
    '<input type="file" data-modal-import-file accept=".json,.md,.markdown,.txt,.opml,.xml" /></div>' +
    '<div class="mm-field"><span>' + escHtml(isZh() ? '导入方式' : 'Target') + '</span>' +
    '<label class="mm-radio"><input type="radio" name="mm-import-target" value="replace" checked> ' + escHtml(isZh() ? '替换当前导图' : 'Replace current') + '</label>' +
    '<label class="mm-radio"><input type="radio" name="mm-import-target" value="new"> ' + escHtml(isZh() ? '新建导图' : 'New map') + '</label></div>';
  var modal = openModal({
    title: t('import'),
    body: html,
    buttons: [
      { label: isZh() ? '取消' : 'Cancel', cls: 'ghost' },
      {
        label: isZh() ? '导入' : 'Import', cls: 'primary',
        onClick: function () {
          var text = modal.body.querySelector('[data-modal-import-text]').value;
          var target = modal.body.querySelector('input[name="mm-import-target"]:checked').value;
  if (!text) { toast(isZh() ? '请粘贴或选择内容' : 'Nothing to import'); return false; }
          var parsed = parseImportText(text);
          if (!parsed) { toast(isZh() ? '无法识别内容格式' : 'Unrecognized content'); return false; }
          applyImport(parsed, target);
        }
      }
    ]
  });
  var fileInput = modal.body.querySelector('[data-modal-import-file]');
  fileInput.onchange = function () {
    var f = fileInput.files && fileInput.files[0];
    if (!f) return;
    var reader = new FileReader();
    reader.onload = function () {
      modal.body.querySelector('[data-modal-import-text]').value = String(reader.result || '');
    };
    reader.readAsText(f);
  };
}

// ---- 重命名弹窗 ---------------------------------------------------------------

function openRenameModal(mapId) {
  mapId = mapId || app.activeId;
  if (!mapId) return;
  var summary = app.maps.find(function (m) { return m.id === mapId; });
  var html = '<div class="mm-field"><input type="text" class="mm-input" data-modal-rename value="' +
    escHtml(summary && summary.title || '') + '" maxlength="120"></div>';
  openModal({
    title: t('rename'),
    body: html,
    buttons: [
      { label: isZh() ? '取消' : 'Cancel', cls: 'ghost' },
      { label: isZh() ? '保存' : 'Save', cls: 'primary', onClick: function (close, body) {
        var v = body.querySelector('[data-modal-rename]').value;
        renameMap(mapId, v);
      } }
    ]
  });
}

// ---- 导出菜单 -----------------------------------------------------------------

function openExportMenu(x, y, mapOverride) {
  var items = [
    { act: 'json', label: 'JSON', icon: 'file' },
    { act: 'markdown', label: 'Markdown', icon: 'file' },
    { act: 'opml', label: 'OPML', icon: 'file' },
    { act: 'svg', label: 'SVG', icon: 'file' },
    { act: 'png', label: 'PNG (2×)', icon: 'file' },
    { act: 'copy-md', label: isZh() ? '复制 Markdown' : 'Copy Markdown', icon: 'copy' }
  ];
  openMenu(items.map(function (it) {
    return { label: it.label, icon: it.icon, onClick: function () { exportMap(it.act, mapOverride); } };
  }), x, y);
}

// ---- 快捷键帮助 ---------------------------------------------------------------

function openShortcutsModal() {
  var groups = isZh() ? [
    { title: '编辑', keys: [['Tab', '添加子节点'], ['Enter', '添加同级节点'], ['F2 / 双击', '编辑节点'], ['Delete', '删除选中'], ['Ctrl/Cmd+C', '复制'], ['Ctrl/Cmd+X', '剪切'], ['Ctrl/Cmd+V', '粘贴'], ['Ctrl/Cmd+D', '创建副本'], ['Ctrl/Cmd+Z', '撤销'], ['Shift+Ctrl/Cmd+Z', '重做']] },
    { title: '导航', keys: [['方向键', '移动选中'], ['Ctrl/Cmd+F', '聚焦搜索框'], ['Esc', '取消选择 / 退出'], ['0', '适应画布'], ['1', '100% 缩放']] },
    { title: '视图', keys: [['L', '连线模式'], ['空格+拖拽', '平移画布'], ['滚轮', '缩放']] },
    { title: '协作', keys: [['?', '打开本帮助'], ['', 'AI 改动通过实时同步更新']] }
  ] : [
    { title: 'Edit', keys: [['Tab', 'Add child'], ['Enter', 'Add sibling'], ['F2 / Double-click', 'Edit node'], ['Delete', 'Delete selection'], ['Ctrl/Cmd+C', 'Copy'], ['Ctrl/Cmd+X', 'Cut'], ['Ctrl/Cmd+V', 'Paste'], ['Ctrl/Cmd+D', 'Duplicate'], ['Ctrl/Cmd+Z', 'Undo'], ['Shift+Ctrl/Cmd+Z', 'Redo']] },
    { title: 'Navigate', keys: [['Arrows', 'Move selection'], ['Ctrl/Cmd+F', 'Focus search'], ['Esc', 'Clear selection / exit'], ['0', 'Fit canvas'], ['1', 'Zoom 100%']] },
    { title: 'View', keys: [['L', 'Connect mode'], ['Space+drag', 'Pan'], ['Wheel', 'Zoom']] },
    { title: 'Collab', keys: [['?', 'This help'], ['', 'AI edits sync live']] }
  ];
  var html = groups.map(function (g) {
    return '<div class="mm-scgroup"><h4>' + escHtml(g.title) + '</h4><ul>' +
      g.keys.map(function (k) {
        return '<li><kbd>' + escHtml(k[0]) + '</kbd><span>' + escHtml(k[1]) + '</span></li>';
      }).join('') + '</ul></div>';
  }).join('');
  openModal({ title: t('shortcuts'), body: html, buttons: [{ label: isZh() ? '关闭' : 'Close', cls: 'ghost' }] });
}

// ---------------------------------------------------------------------------
// 右键菜单
// ---------------------------------------------------------------------------

var menuEl = null;

function openMenu(items, x, y) {
  closeMenu();
  menuEl = el('div', 'mm-menu');
  items.forEach(function (it) {
    if (!it) return;
    var btn = el('button', 'mm-menu__item');
    btn.innerHTML = '<span class="mm-menu__ico">' + icon(it.icon || 'file') + '</span><span>' + escHtml(it.label) + '</span>';
    btn.onclick = function () { closeMenu(); it.onClick && it.onClick(); };
    menuEl.appendChild(btn);
  });
  document.body.appendChild(menuEl);
  var vw = window.innerWidth, vh = window.innerHeight;
  var r = menuEl.getBoundingClientRect();
  menuEl.style.left = clamp(x, 4, vw - r.width - 4) + 'px';
  menuEl.style.top = clamp(y, 4, vh - r.height - 4) + 'px';
  setTimeout(function () {
    document.addEventListener('pointerdown', onMenuOutside, true);
    document.addEventListener('keydown', onMenuKey, true);
  }, 0);
}

function closeMenu() {
  if (menuEl) { menuEl.remove(); menuEl = null; }
  if (app.filterEl) { app.filterEl.remove(); app.filterEl = null; }
  document.removeEventListener('pointerdown', onMenuOutside, true);
  document.removeEventListener('pointerdown', onFilterOutside, true);
  document.removeEventListener('keydown', onMenuKey, true);
}

function onMenuOutside(e) {
  if (menuEl && !menuEl.contains(e.target)) closeMenu();
}
function onMenuKey(e) { if (e.key === 'Escape') closeMenu(); }

function openContextMenu(kind, payload, x, y) {
  payload = payload || {};
  var items = [];
  if (kind === 'node') {
    var id = payload.nodeId || primaryNodeId();
    items = [
      { label: t('addChild'), icon: 'plus', onClick: function () { addChild(id); } },
      { label: t('addSibling'), icon: 'chevronRight', onClick: function () { addSibling(id); } },
      { label: isZh() ? '编辑' : 'Edit', icon: 'rename', onClick: function () { id && editNode(id); } },
      { label: t('copy'), icon: 'copy', onClick: function () { copySelection(); } },
      { label: t('cut'), icon: 'cut', onClick: function () { cutSelection(); } },
      { label: t('paste'), icon: 'paste', onClick: function () { pasteClipboard(); } },
      { label: isZh() ? '复制 Markdown' : 'Copy Markdown', icon: 'file', onClick: function () {
        if (id && hasCore() && MM.core.copyBranchMarkdown) writeClipboard(MM.core.copyBranchMarkdown(app.map, id));
      } },
      { label: isZh() ? '折叠 / 展开' : 'Collapse / expand', icon: 'collapse', onClick: function () {
        var n = nodeById(id); if (!n) return;
        applyOps([{ op: 'update_node', node_id: id, collapsed: !n.collapsed }], { label: 'toggle collapse' });
      } },
      { label: isZh() ? '设为任务' : 'Create task', icon: 'task', onClick: function () { createTaskFromNode(id); } },
      { label: t('delete'), icon: 'trash', danger: true, onClick: function () { deleteSelection(); } }
    ];
  } else if (kind === 'edge') {
    items = [
      { label: isZh() ? '编辑标签' : 'Edit label', icon: 'rename', onClick: function () {
        var edge = payload.edgeId && app.map.edges.find(function (e) { return e.id === payload.edgeId; });
        if (!edge) return;
        var label = window.prompt(isZh() ? '连线标签' : 'Edge label', edge.label || '');
        if (label != null) applyOps([{ op: 'update_edge', edge_id: edge.id, label: label }], { label: 'edge label' });
      } },
      { label: t('delete'), icon: 'trash', danger: true, onClick: function () {
        if (payload.edgeId) applyOps([{ op: 'delete_edge', edge_id: payload.edgeId }], { label: t('delete') });
      } }
    ];
  } else {
    items = [
      { label: t('addChild'), icon: 'plus', onClick: function () { addChild(rootId()); } },
      { label: t('expandAll'), icon: 'expand', onClick: expandAll },
      { label: t('collapseAll'), icon: 'collapse', onClick: collapseAll },
      { label: t('fit'), icon: 'fit', onClick: function () { app.canvas && app.canvas.fit && app.canvas.fit(); } },
      { label: t('paste'), icon: 'paste', onClick: pasteClipboard },
      { label: t('import'), icon: 'import', onClick: openImportModal },
      { label: t('export'), icon: 'export', onClick: function () { openExportMenu(x, y); } }
    ];
  }
  openMenu(items, x, y);
}

function collapseAll() {
  if (!app.map) return;
  var ops = app.map.nodes.filter(function (n) { return n.children != null || true; }).map(function (n) {
    var kids = hasCore() && MM.core.childrenOf ? MM.core.childrenOf(app.map, n.id) : [];
    return kids.length ? { op: 'update_node', node_id: n.id, collapsed: true } : null;
  }).filter(Boolean);
  applyOps(ops, { label: t('collapseAll') }).catch(function () {});
}

function expandAll() {
  if (!app.map) return;
  var ops = app.map.nodes.map(function (n) { return { op: 'update_node', node_id: n.id, collapsed: false }; });
  applyOps(ops, { label: t('expandAll') }).catch(function () {});
}

// ---------------------------------------------------------------------------
// 演示模式
// ---------------------------------------------------------------------------

function enterPresent() {
  app.presenting = true;
  // 记住进入前的视口，退出时恢复；进入后 .mm-shell 变成 fixed 全屏，需要
  // 等一帧让画布拿到新的 100vw×100vh 尺寸再 fit。
  app.viewBeforePresent = app.canvas && typeof app.canvas.getViewport === 'function'
    ? app.canvas.getViewport() : null;
  app.rootEl.classList.add('mm-present');
  document.body.classList.add('mm-presenting');
  if (app.canvas && typeof app.canvas.setPresentation === 'function') app.canvas.setPresentation(true);
  setTimeout(function () {
    try { window.dispatchEvent(new Event('resize')); } catch (e) {}
    if (app.presenting && app.canvas && typeof app.canvas.fit === 'function') {
      try { app.canvas.fit(2.0); } catch (e) {}
    }
  }, 40);
}
function exitPresent() {
  app.presenting = false;
  app.rootEl.classList.remove('mm-present');
  document.body.classList.remove('mm-presenting');
  if (app.canvas && typeof app.canvas.setPresentation === 'function') app.canvas.setPresentation(false);
  var saved = app.viewBeforePresent;
  app.viewBeforePresent = null;
  setTimeout(function () {
    try { window.dispatchEvent(new Event('resize')); } catch (e) {}
    if (saved && app.canvas && typeof app.canvas.setViewport === 'function') {
      try { app.canvas.setViewport(saved); } catch (e) {}
    }
  }, 40);
}
function togglePresent() { app.presenting ? exitPresent() : enterPresent(); }

function presentNavigate(dir) {
  if (!app.map) return;
  var id = primaryNodeId();
  if (!id) { focusNode(rootId()); return; }
  var node = nodeById(id);
  var next = null;
  if (dir === 'down' || dir === 'right') {
    var kids = hasCore() && MM.core.childrenOf ? MM.core.childrenOf(app.map, id) : [];
    if (kids.length) next = kids[0].id;
  }
  if (!next && (dir === 'up' || dir === 'left')) next = node.parentId;
  if (!next) {
    var sib = siblingsOf(id);
    var idx = sib.index + (dir === 'down' || dir === 'right' ? 1 : -1);
    if (sib.list[idx]) next = sib.list[idx].id;
  }
  if (next) focusNode(next);
}

// ---------------------------------------------------------------------------
// host 对象（供 Canvas / Inspector / AI 调用）
// ---------------------------------------------------------------------------

function makeHost() {
  return {
    getMap: function () { return app.map; },
    getSelection: function () { return deepClone(app.selection); },
    setSelection: setSelection,
    getView: getView,
    setView: setView,
    applyOps: applyOps,
    refresh: refreshMap,
    undo: undo,
    redo: redo,
    getTasks: function () { return app.tasks; },
    getMembers: function () { return app.members; },
    toast: toast,
    confirm: function (msg, opts) { return confirmBox(msg, opts); },
    confirmBox: function (msg, opts) { return confirmBox(msg, opts); },
    lang: ctx().lang || 'zh',
    isZh: isZh(),
    t: t,
    openContextMenu: openContextMenu,
    addChild: addChild,
    addSibling: addSibling,
    deleteSelection: deleteSelection,
    duplicateSelection: duplicateSelection,
    copySelection: copySelection,
    cutSelection: cutSelection,
    pasteClipboard: pasteClipboard,
    moveSibling: moveSibling,
    indent: indent,
    outdent: outdent,
    focusNode: focusNode,
    focusSearch: focusSearch,
    toggleShortcuts: openShortcutsModal,
    createTaskFromNode: createTaskFromNode,
    deleteMap: deleteMap,
    renameMap: renameMap,
    openImport: openImportModal,
    openExport: function () { openExportMenu(app.els.toolbar ? app.els.toolbar.getBoundingClientRect().left + 100 : 100, 60); },
    aiEdit: aiEdit,
    toggleAiPanel: toggleAiPanel,
    toggleOutline: toggleOutline,
    exitPresentation: exitPresent,
    startConnect: function () { if (app.canvas && typeof app.canvas.startConnect === 'function') app.canvas.startConnect(); },
    editNodeEnded: function () { renderAll({ skipInspector: true }); },
    refreshTeam: refreshTeam,
    openChat: typeof ctx().onOpenChat === 'function' ? ctx().onOpenChat : null,
    openLink: typeof ctx().openLink === 'function' ? ctx().openLink : null
  };
}

// ---------------------------------------------------------------------------
// 事件绑定
// ---------------------------------------------------------------------------

function bindEvents() {
  // 先解绑旧监听：renderSkeleton() 会重建 rail/toolbar/tabs 元素，重试加载后
  // 必须把监听重新挂到新元素上，同时不能重复挂 document/window 级监听。
  unbindEvents();
  app.rootEl.addEventListener('click', onRootClick);
  app.rootEl.addEventListener('input', onRootInput);
  app.els.toolbar.addEventListener('click', onToolbarClick);
  app.els.toolbar.addEventListener('keydown', onToolbarKey);
  app.els.toolbar.addEventListener('change', onToolbarChange);
  app.els.toolbar.addEventListener('input', onToolbarInput);
  document.addEventListener('keydown', onGlobalKey, true);
  window.addEventListener('resize', onResize);
  if (app.outlineOnly) return;
  // 左栏：事件委托
  app.els.railList.addEventListener('click', onRailClick);
  app.els.tabs.addEventListener('click', onTabsClick);
  if (app.mq) app.mq.addListener(onNarrow);
}

function unbindEvents() {
  document.removeEventListener('keydown', onGlobalKey, true);
  window.removeEventListener('resize', onResize);
  if (app.mq) app.mq.removeListener(onNarrow);
  closeMenu();
}

function onRailClick(e) {
  var openBtn = e.target.closest ? e.target.closest('[data-map-open]') : null;
  var moreBtn = e.target.closest ? e.target.closest('[data-map-more]') : null;
  if (openBtn) {
  var id = openBtn.getAttribute('data-map-open');
  openMap(id);
  } else if (moreBtn) {
    var mid = moreBtn.getAttribute('data-map-more');
    var r = moreBtn.getBoundingClientRect();
    openMapMenu(mid, r.left + r.width, r.top);
  }
}

function openMapMenu(id, x, y) {
  openMenu([
    { label: t('rename'), icon: 'rename', onClick: function () { openRenameModal(id); } },
    { label: t('duplicate'), icon: 'copy', onClick: function () { duplicateMap(id); } },
    { label: t('fromTeam'), icon: 'task', onClick: fromTeam },
    { label: t('export'), icon: 'export', onClick: function () {
      if (app.activeId !== id) {
        api('/mindmaps/' + encodeURIComponent(id) + '?session=' + encodeURIComponent(sessionId())).then(function (resp) {
          openExportMenu(x, y, resp.map);
        }).catch(function (e) { toast(String((e && e.message) || e)); });
      } else openExportMenu(x, y);
    } },
    { label: t('delete'), icon: 'trash', danger: true, onClick: function () { deleteMap(id); } }
  ], x, y);
}

function onRootInput(e) {
  var search = e.target.closest ? e.target.closest('[data-rail-search]') : null;
  if (search) { debounce(renderRail, 120)(); }
}

function onRootClick(e) {
  var btn = e.target.closest ? e.target.closest('[data-rail-new]') : null;
  if (btn) { openNewMapModal(); return; }
  var retry = e.target.closest ? e.target.closest('[data-mm-retry]') : null;
  if (retry) { load(); }
}

function onToolbarClick(e) {
  var btn = e.target.closest ? e.target.closest('[data-act]') : null;
  if (!btn || btn.disabled) return;
  var act = btn.getAttribute('data-act');
  switch (act) {
    case 'toggle-rail':
      app.railOpen = !app.railOpen;
      app.rootEl.classList.toggle('mm-rail-open', app.railOpen);
      renderToolbar();
      break;
    case 'add-child': addChild(); break;
    case 'add-sibling': addSibling(); break;
    case 'delete-selection': deleteSelection(); break;
    case 'undo': undo(); break;
    case 'redo': redo(); break;
    case 'connect': hostSafe('startConnect'); break;
    case 'collapse-all': collapseAll(); break;
    case 'expand-all': expandAll(); break;
    case 'fit': if (app.canvas && app.canvas.fit) app.canvas.fit(); break;
    case 'search-prev': jumpSearch(-1); break;
    case 'search-next': jumpSearch(1); break;
    case 'filter': {
      var fr = btn.getBoundingClientRect();
      openFilterMenu(fr.left, fr.bottom);
      break;
    }
    case 'present': togglePresent(); break;
    case 'import': openImportModal(); break;
    case 'export': openExportMenu(btn.getBoundingClientRect().left, btn.getBoundingClientRect().bottom); break;
    case 'toggle-ai': toggleAiPanel(); break;
    case 'toggle-outline': toggleOutline(); break;
    case 'shortcuts': openShortcutsModal(); break;
    case 'rename-map': openRenameModal(app.activeId); break;
    case 'new-map': createMap('blank', isZh() ? '新导图' : 'Untitled map'); break;
  }
}

function hostSafe(name) {
  var h = makeHost();
  if (typeof h[name] === 'function') h[name]();
}

function onToolbarKey(e) {
  var input = e.target.closest ? e.target.closest('[data-search-input]') : null;
  if (!input) return;
  if (e.key === 'Enter') { e.preventDefault(); e.shiftKey ? jumpSearch(-1) : jumpSearch(1); }
  else if (e.key === 'Escape') { input.value = ''; app.searchQuery = ''; runSearch(); input.blur(); }
}

function onToolbarChange(e) {
  var mapSel = e.target.closest ? e.target.closest('select[data-act="map-select"]') : null;
  if (mapSel) { openMap(mapSel.value); return; }
  var sel = e.target.closest ? e.target.closest('select[data-act="layout"]') : null;
  if (sel) {
    applyOps([{ op: 'update_map', layout: sel.value }], { label: 'layout' });
  }
}

function onToolbarInput(e) {
  var input = e.target.closest ? e.target.closest('[data-search-input]') : null;
  if (!input) return;
  app.searchQuery = input.value;
  debouncedSearch();
}

function onTabsClick(e) {
  var tab = e.target.closest ? e.target.closest('[data-tab]') : null;
  if (tab) setTab(tab.getAttribute('data-tab'));
}

function onGlobalKey(e) {
  if (!app.mounted) return;
  var target = e.target;
  var typing = target && (target.tagName === 'INPUT' || target.tagName === 'TEXTAREA' || target.isContentEditable);
  if (e.key === 'Escape') {
    if (menuEl || app.filterEl) { closeMenu(); return; }
    if (app.presenting) { exitPresent(); return; }
    if (typing) return;
    if (app.selection.nodes.length || app.selection.edges.length) {
      setSelection({ nodes: [], edges: [], primary: null });
    }
    return;
  }
  if (typing) return;
  if (e.key === '?') { openShortcutsModal(); return; }
  if (app.presenting) {
    if (e.key === 'ArrowRight' || e.key === 'ArrowDown') { e.preventDefault(); presentNavigate('down'); }
    else if (e.key === 'ArrowLeft' || e.key === 'ArrowUp') { e.preventDefault(); presentNavigate('up'); }
  }
}

function onResize() {
  // 从别的 tab / 别的页面切回来时容器才有真实宽高，这里补一次首次适配。
  maybeFit();
  if (app.canvas && typeof app.canvas.resize === 'function') {
    try { app.canvas.resize(); } catch (e) {}
  }
  renderStatus();
}

function onNarrow() {
  if (!app.rootEl || !app.mq) return;
  app.rootEl.classList.toggle('mm-shell--narrow', app.mq.matches);
}

// ---------------------------------------------------------------------------
// SSE
// ---------------------------------------------------------------------------

function applySseRefresh(payload) {
  refreshMap().then(function () {
    if (payload.nodeId && existsNode(payload.nodeId) && app.canvas && app.canvas.flashNodes) {
      app.canvas.flashNodes([payload.nodeId]);
    }
    app.busyAi = false;
    if (app.ai && typeof app.ai.setBusy === 'function') app.ai.setBusy(false);
    renderAll({ skipInspector: true });
  });
}

function isEditingAny() {
  if (app.canvas && typeof app.canvas.isEditing === 'function' && app.canvas.isEditing()) return true;
  if (app.outline && typeof app.outline.isEditing === 'function' && app.outline.isEditing()) return true;
  return false;
}

// 内联编辑 / 拖拽进行中时把 SSE 刷新推迟到提交结束，而不是固定 600ms 后打断输入。
function scheduleSseRefresh(payload) {
  var key = 'mm-sse-refresh';
  if (app.timers[key]) clearTimeout(app.timers[key]);
  var tries = 0;
  function tick() {
    var editing = isEditingAny();
    if (editing && tries < 75) {
      tries += 1;
      app.timers[key] = setTimeout(tick, 400);
      return;
    }
    delete app.timers[key];
    applySseRefresh(payload);
  }
  app.timers[key] = setTimeout(tick, 400);
}

function onSse(ev) {
  if (!app.mounted || !ev) return;
  var type = ev.type || ev.event || '';
  var payload = ev.data || ev.payload || ev;

  if (type === 'team.mindmap') {
    if (payload.mapId !== app.activeId) {
      if (payload.deleted) refreshMapListOnly();
      return;
    }
    // 本人刚刚提交的乐观更新：短暂忽略回声。
    if (Date.now() < app.ignoreSseUntil) return;
    if (payload.revision && app.map && payload.revision <= app.map.revision) return;

    // 内联编辑 / 拖拽中：延迟刷新，避免打断。
    var editing = isEditingAny();
    if (editing) {
      scheduleSseRefresh(payload);
      return;
    }
    applySseRefresh(payload);
    return;
  }

  if (type === 'subagent.end') {
    var label = payload.label || '';
    if (label === '思维导图编辑师') {
      app.busyAi = false;
      if (app.ai && typeof app.ai.setBusy === 'function') app.ai.setBusy(false);
      refreshMap().then(function () { renderAll({ skipInspector: true }); });
    }
  }

  // 转交 AI 面板自己的 SSE 处理。
  if (app.ai && typeof app.ai.onSse === 'function') {
    try { app.ai.onSse(ev); } catch (e) {}
  }
}

function refreshMapListOnly() {
  if (!sessionId()) return;
  api('/mindmaps?session=' + encodeURIComponent(sessionId())).then(function (resp) {
    app.maps = resp.maps || app.maps;
    if (resp.activeMapId && resp.activeMapId !== app.activeId) openMap(resp.activeMapId);
    renderRail();
  }).catch(function () {});
}

// ---------------------------------------------------------------------------
// 对外 API
// ---------------------------------------------------------------------------

function mount(rootEl, ctxConfig) {
  app.rootEl = rootEl;
  app.ctx = ctxConfig || {};
  app.outlineOnly = !!(ctxConfig && ctxConfig.outlineOnly);
  if (typeof window !== 'undefined' && window.matchMedia) {
    app.mq = window.matchMedia('(max-width: 760px)');
  }
  if (!hasCore()) {
    app.mounted = true;
    renderEmpty(t('moduleMissing'));
    return Promise.resolve();
  }
  if (!sessionId()) {
    app.mounted = true;
    renderEmpty(t('emptySession'));
    return Promise.resolve();
  }
  app.mounted = true;
  // load() 会先 renderSkeleton() 再 bindEvents()；mount 本身不再提前绑定，
  // 否则 app.els 尚未创建，bindEvents 会直接抛错导致整页空白。
  return load();
}

function unmount() {
  unbindEvents();
  // 关闭挂在 body 上的弹窗/菜单，避免切页后残留。
  if (app.modals && app.modals.length) {
    app.modals.slice().forEach(function (m) { try { m.close(); } catch (e) {} });
    app.modals = [];
  }
  try { closeMenu(); } catch (e) {}
  if (document.body) {
    document.body.querySelectorAll('.mm-modal-wrap, .mm-menu').forEach(function (n) { n.remove(); });
  }
  if (app.canvas && typeof app.canvas.destroy === 'function') { try { app.canvas.destroy(); } catch (e) {} }
  if (app.inspector && typeof app.inspector.destroy === 'function') { try { app.inspector.destroy(); } catch (e) {} }
  if (app.outline && typeof app.outline.destroy === 'function') { try { app.outline.destroy(); } catch (e) {} }
  if (app.ai && typeof app.ai.destroy === 'function') { try { app.ai.destroy(); } catch (e) {} }
  Object.keys(app.timers).forEach(function (k) { clearTimeout(app.timers[k]); });
  app.timers = {};
  if (app.rootEl) app.rootEl.innerHTML = '';
  app.canvas = app.inspector = app.outline = app.ai = null;
  app.mounted = false;
  app.outlineOnly = false;
  app.map = null;
  app.maps = [];
  app.activeId = null;
  app.presenting = false;
  app.saving = false;
  app.busyAi = false;
  app.opChain = Promise.resolve();
  app.selection = { nodes: [], edges: [], primary: null };
  app.fitted = {};
  app.ignoreSseUntil = 0;
}

MM.app = {
  mount: mount,
  unmount: unmount,
  onSse: onSse,
  isMounted: function () { return app.mounted; },
  onResize: onResize,
  openMap: openMap,
  getMap: function () { return app.map; },
  getSelection: function () { return deepClone(app.selection); },
  refreshTeam: refreshTeam,
  showShortcuts: openShortcutsModal
};

if (typeof module !== 'undefined' && module.exports) {
  module.exports = MM.app;
}

})(typeof window !== 'undefined' ? window : globalThis);
