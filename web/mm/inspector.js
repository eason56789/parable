/*!
 * Parable 团队页思维导图 — 属性面板 + 大纲
 * web/mm/inspector.js  (契约 5.3)
 *
 * 经典 IIFE，挂载 window.MM.Inspector：
 *   Inspector.create(container, host)        -> { render(), destroy(), focusField(name), setBusy(b) }
 *   Inspector.createOutline(container, host) -> { render(), destroy() }
 *   Inspector.renderOutline(container, host)  -> 一次性渲染大纲（内部仍走事件委托）
 *
 * 所有修改均通过 host.applyOps(ops, {label, history}) 提交，不直接改 map；
 * 所有用户文本先经本地 esc() 转义再拼 HTML。
 */
(function (root, factory) {
  'use strict';
  var api = factory();
  if (typeof module !== 'undefined' && module.exports) {
    module.exports = api;
  }
  root.MM = root.MM || {};
  root.MM.Inspector = api;
})(typeof self !== 'undefined' ? self : this, function () {
  'use strict';

  /* ------------------------------------------------------------------ */
  /* 常量与文案（MM.core 缺失时的兜底形状，与契约第 2/5.1 节对齐）          */
  /* ------------------------------------------------------------------ */

  var FALLBACK_SHAPES = ['rounded', 'pill', 'rect', 'underline', 'cloud', 'card'];
  var FALLBACK_STATUSES = ['none', 'todo', 'doing', 'done', 'blocked'];
  var FALLBACK_PRIORITIES = ['none', 'low', 'medium', 'high', 'urgent'];
  var FALLBACK_LAYOUTS = ['right', 'left', 'both', 'org', 'radial', 'fishbone'];
  var FALLBACK_CONNECTIONS = ['curve', 'elbow', 'straight', 'tapered'];
  var FALLBACK_GRIDS = ['dots', 'lines', 'none'];
  var FALLBACK_FONTS = ['sans', 'serif', 'mono', 'round'];

  var FALLBACK_PALETTE = [
    { key: 'accent', hex: '#d97757', label: '强调' },
    { key: 'red', hex: '#e5604e', label: '红' },
    { key: 'orange', hex: '#e8923c', label: '橙' },
    { key: 'yellow', hex: '#d8b13f', label: '黄' },
    { key: 'green', hex: '#46bf72', label: '绿' },
    { key: 'teal', hex: '#42c8c8', label: '青' },
    { key: 'blue', hex: '#4099ff', label: '蓝' },
    { key: 'purple', hex: '#7b5ce5', label: '紫' },
    { key: 'pink', hex: '#e560a8', label: '粉' },
    { key: 'brown', hex: '#8a6a4f', label: '棕' },
    { key: 'gray', hex: '#8a8880', label: '灰' },
    { key: 'dark', hex: '#3a3a38', label: '墨' }
  ];

  var FALLBACK_ICONS = [
    '📌', '💡', '✅', '⭐', '🔥', '🎯', '📝', '📂', '📁', '🔗',
    '⚙️', '🚀', '🛠️', '📊', '📈', '📉', '🧩', '🔍', '⚠️', '❓',
    '❗', '💬', '🗂️', '📅', '⏰', '🔔', '🏷️', '👤', '🤝', '🚧',
    '🎨', '📐', '🧭', '📎', '🗒️', '🧠', '💼', '🌱', '🏁', '🧪'
  ];

  var THEME_PRESETS = {
    paper:  { accent: '#d97757', background: '#faf9f5', nodeFill: '#ffffff', textColor: '#141413', lineColor: '#8a8880' },
    ocean:  { accent: '#4099ff', background: '#f2f7fc', nodeFill: '#ffffff', textColor: '#16202a', lineColor: '#7d95ad' },
    forest: { accent: '#46bf72', background: '#f4f8f2', nodeFill: '#ffffff', textColor: '#18241a', lineColor: '#7fa384' },
    sunset: { accent: '#e8923c', background: '#fdf6f0', nodeFill: '#ffffff', textColor: '#2a1d14', lineColor: '#b08a6d' },
    mono:   { accent: '#5f5e58', background: '#f4f4f1', nodeFill: '#ffffff', textColor: '#1a1a18', lineColor: '#9c9a92' },
    night:  { accent: '#e8896b', background: '#222220', nodeFill: '#30302e', textColor: '#f2f0ea', lineColor: '#6b6961' }
  };

  var STATUS_LABEL = { none: '无', todo: '待办', doing: '进行中', done: '已完成', blocked: '阻塞' };
  var PRIORITY_LABEL = { none: '无', low: '低', medium: '中', high: '高', urgent: '紧急' };
  var SHAPE_LABEL = { rounded: '圆角', pill: '胶囊', rect: '矩形', underline: '下划线', cloud: '云朵', card: '卡片' };
  var LAYOUT_LABEL = { right: '向右', left: '向左', both: '双侧', org: '组织结构', radial: '放射', fishbone: '鱼骨' };
  var CONNECTION_LABEL = { curve: '曲线', elbow: '折线', straight: '直线', tapered: '锥形' };
  var GRID_LABEL = { dots: '点阵', lines: '网格', none: '无' };
  var FONT_LABEL = { sans: '无衬线', serif: '衬线', mono: '等宽', round: '圆体' };
  var KIND_LABEL = { relation: '关联', dependency: '依赖', flow: '流程' };
  var EDGE_STYLE_LABEL = { solid: '实线', dashed: '虚线', dotted: '点线' };

  var TAG_LIMIT = 16;
  var TAG_MAX_LEN = 32;
  var DEBOUNCE_MS = 400;

  /* ------------------------------------------------------------------ */
  /* 基础工具                                                            */
  /* ------------------------------------------------------------------ */

  function esc(v) {
    if (v === null || v === undefined) return '';
    return String(v).replace(/[&<>"'/]/g, function (c) {
      return { '&': '&amp;', '<': '&lt;', '>': '&gt;', '"': '&quot;', "'": '&#39;', '/': '&#47;' }[c];
    });
  }

  function mmCore() {
    var g = typeof globalThis !== 'undefined' ? globalThis : (typeof self !== 'undefined' ? self : null);
    return (g && g.MM && g.MM.core) || null;
  }

  function listFrom(core, key, fallback) {
    var c = mmCore();
    if (c && Array.isArray(c[key]) && c[key].length) return c[key];
    return fallback;
  }

  function palette() {
    var c = mmCore();
    if (c && Array.isArray(c.PALETTE) && c.PALETTE.length) return c.PALETTE;
    return FALLBACK_PALETTE;
  }

  function icons() {
    var c = mmCore();
    if (c && Array.isArray(c.ICONS) && c.ICONS.length) return c.ICONS;
    return FALLBACK_ICONS;
  }

  function findNode(map, id) {
    if (!map || !Array.isArray(map.nodes)) return null;
    for (var i = 0; i < map.nodes.length; i++) {
      if (map.nodes[i].id === id) return map.nodes[i];
    }
    return null;
  }

  function childrenOf(map, pid) {
    if (!map || !Array.isArray(map.nodes)) return [];
    return map.nodes
      .filter(function (n) { return n.parentId === pid; })
      .slice()
      .sort(function (a, b) { return (a.order || 0) - (b.order || 0); });
  }

  function findEdge(map, id) {
    if (!map || !Array.isArray(map.edges)) return null;
    for (var i = 0; i < map.edges.length; i++) {
      if (map.edges[i].id === id) return map.edges[i];
    }
    return null;
  }

  function validLink(v) {
    return /^(https?:\/\/|mailto:)/i.test(String(v || '').trim());
  }

  function fmtTime(ts) {
    if (!ts) return '—';
    var c = mmCore();
    if (c && typeof c.fmtTime === 'function') return c.fmtTime(ts);
    var d = new Date(ts);
    if (isNaN(d.getTime())) return '—';
    function p(n) { return n < 10 ? '0' + n : '' + n; }
    return d.getFullYear() + '-' + p(d.getMonth() + 1) + '-' + p(d.getDate()) +
      ' ' + p(d.getHours()) + ':' + p(d.getMinutes());
  }

  /* 极简 Markdown 预览：先整体转义，再做少量行内/行级渲染 */
  function mdPreview(src) {
    var h = esc(src);
    h = h.replace(/^### (.*)$/gm, '<div class="mm-md-h3">$1</div>');
    h = h.replace(/^## (.*)$/gm, '<div class="mm-md-h2">$1</div>');
    h = h.replace(/^# (.*)$/gm, '<div class="mm-md-h1">$1</div>');
    h = h.replace(/\*\*(.+?)\*\*/g, '<strong>$1</strong>');
    h = h.replace(/`([^`]+)`/g, '<code>$1</code>');
    h = h.replace(/\n/g, '<br>');
    return h;
  }

  function normalizeStats(map) {
    var c = mmCore();
    if (c && typeof c.stats === 'function') {
      try { return c.stats(map); } catch (_e) { /* fall through */ }
    }
    var nodes = (map && map.nodes) || [];
    var edges = (map && map.edges) || [];
    var words = 0, done = 0, progressSum = 0, progressN = 0;
    var depth = 0;
    nodes.forEach(function (n) {
      var t = String(n.text || '').trim();
      if (t) words += t.split(/\s+/).filter(Boolean).length;
      if (n.status === 'done') done++;
      if (typeof n.progress === 'number') { progressSum += n.progress; progressN++; }
    });
    var byId = {};
    nodes.forEach(function (n) { byId[n.id] = n; });
    nodes.forEach(function (n) {
      var d = 1, cur = n;
      while (cur && cur.parentId && byId[cur.parentId]) { d++; cur = byId[cur.parentId]; }
      if (d > depth) depth = d;
    });
    return {
      nodes: nodes.length, edges: edges.length, words: words, done: done,
      progressAvg: progressN ? Math.round(progressSum / progressN) : 0,
      maxDepth: depth
    };
  }

  /* ------------------------------------------------------------------ */
  /* Ops 构造与提交                                                       */
  /* ------------------------------------------------------------------ */

  /* update_node 字段映射（camelCase 入参 -> snake_case op 字段） */
  var NODE_FIELD_MAP = {
    text: 'text', note: 'note', icon: 'icon', color: 'color', textColor: 'text_color',
    shape: 'shape', status: 'status', priority: 'priority', progress: 'progress',
    collapsed: 'collapsed', tags: 'tags', assignee: 'assignee', taskId: 'task_id', link: 'link'
  };

  function buildNodeOp(nodeId, patch) {
    var op = { op: 'update_node', node_id: nodeId };
    var clear = [];
    Object.keys(patch).forEach(function (k) {
      if (k === 'clear_fields') {
        clear = clear.concat(patch[k]);
        return;
      }
      var v = patch[k];
      if (v === undefined) return;
      var field = NODE_FIELD_MAP[k] || k;
      if (v === null || v === '') { clear.push(field); return; }
      op[field] = v;
    });
    if (clear.length) op.clear_fields = clear;
    return op;
  }

  /* ------------------------------------------------------------------ */
  /* Inspector 控制器                                                    */
  /* ------------------------------------------------------------------ */

  function Inspector(container, host) {
    this.container = container;
    this.host = host;
    this.state = {
      collapsed: Object.create(null),   // 分区折叠：secId -> true
      pendingFocus: null,              // focusField(name) 请求聚焦的字段
      debouncers: Object.create(null),
      lastCommitted: Object.create(null), // 字段键 -> 上次已提交值（避免重复写盘）
      notePreview: false,
      destroyed: false
    };
    var self = this;

    this._onClick = function (e) { self.onClick(e); };
    this._onInput = function (e) { self.onInput(e); };
    this._onChange = function (e) { self.onChange(e); };
    this._onKeydown = function (e) { self.onKeydown(e); };

    container.addEventListener('click', this._onClick);
    container.addEventListener('input', this._onInput);
    container.addEventListener('change', this._onChange);
    container.addEventListener('keydown', this._onKeydown);
  }

  Inspector.prototype.map = function () { return this.host.getMap ? this.host.getMap() : null; };
  Inspector.prototype.sel = function () {
    return this.host.getSelection ? this.host.getSelection() : { nodes: [], edges: [], primary: null };
  };

  Inspector.prototype.commit = function (ops, label) {
    if (!ops || !ops.length) return;
    var h = this.host;
    var r;
    try {
      r = h.applyOps(ops, { label: label, history: true });
    } catch (err) {
      this.fail(err);
      return;
    }
    if (r && typeof r.then === 'function') {
      var self = this;
      r.catch(function (err) { self.fail(err); });
    }
  };

  Inspector.prototype.fail = function (err) {
    var h = this.host;
    if (h && typeof h.toast === 'function') {
      h.toast((err && err.message) ? err.message : String(err), 'error');
    }
  };

  Inspector.prototype.flushDebounce = function (key) {
    var d = this.state.debouncers[key];
    if (d) { clearTimeout(d); this.state.debouncers[key] = null; }
  };

  Inspector.prototype.focusField = function (name) {
    this.state.pendingFocus = name;
    this.render();
  };

  Inspector.prototype.setBusy = function (b) {
    this.container.classList.toggle('mm-insp--busy', !!b);
  };

  Inspector.prototype.destroy = function () {
    this.state.destroyed = true;
    Object.keys(this.state.debouncers).forEach(function (k) { clearTimeout(this.state.debouncers[k]); }, this);
    this.container.removeEventListener('click', this._onClick);
    this.container.removeEventListener('input', this._onInput);
    this.container.removeEventListener('change', this._onChange);
    this.container.removeEventListener('keydown', this._onKeydown);
    if (this._onBlur) this.container.removeEventListener('blur', this._onBlur, true);
    this.container.innerHTML = '';
  };

  /* ---------------- 焦点 / 选区保护 ---------------- */

  Inspector.prototype.captureFocus = function () {
    if (typeof document === 'undefined') return null;
    var active = document.activeElement;
    if (!active || !this.container.contains(active)) return null;
    var field = active.getAttribute('data-mm-field');
    if (!field) return null;
    return {
      field: field,
      nodeId: active.getAttribute('data-node-id'),
      edgeId: active.getAttribute('data-edge-id'),
      value: active.value,
      selStart: typeof active.selectionStart === 'number' ? active.selectionStart : null,
      selEnd: typeof active.selectionEnd === 'number' ? active.selectionEnd : null,
      scrollTop: active.scrollTop
    };
  };

  Inspector.prototype.restoreFocus = function (saved) {
    var targetField = this.state.pendingFocus || (saved && saved.field);
    if (!targetField) return;
    var self = this;
    function apply() {
      if (self.state.destroyed) return;
      var el = self.container.querySelector('[data-mm-field="' + targetField + '"]');
      if (!el) return;
      if (saved && saved.field === targetField && saved.value !== el.value) {
        // 重建后值与输入中不一致（防抖尚未提交），不打断输入
        return;
      }
      el.focus();
      if (saved && saved.selStart !== null && el.value.length >= saved.selEnd) {
        try { el.setSelectionRange(saved.selStart, saved.selEnd); } catch (_e) { /* noop */ }
      } else {
        try { el.setSelectionRange(el.value.length, el.value.length); } catch (_e) { /* noop */ }
      }
      if (saved && typeof saved.scrollTop === 'number') el.scrollTop = saved.scrollTop;
      self.state.pendingFocus = null;
    }
    if (typeof requestAnimationFrame === 'function') requestAnimationFrame(apply);
    else apply();
  };

  /* ---------------- 主渲染 ---------------- */

  Inspector.prototype.render = function () {
    if (this.state.destroyed) return;
    var map = this.map();
    var sel = this.sel();
    var saved = this.captureFocus();

    var html = '';
    if (!map) {
      html = '<div class="mm-insp-empty">暂无导图</div>';
    } else if (sel.edges && sel.edges.length === 1 && (!sel.nodes || sel.nodes.length === 0)) {
      html = this.renderEdge(map, sel.edges[0]);
    } else if (sel.nodes && sel.nodes.length > 1) {
      html = this.renderMulti(map, sel.nodes);
    } else if (sel.nodes && sel.nodes.length === 1) {
      html = this.renderNode(map, sel.nodes[0]);
    } else {
      html = this.renderMap(map);
    }

    this.container.innerHTML = '<div class="mm-insp">' + html + '</div>';
    this.restoreFocus(saved);
  };

  /* ---------------- 通用片段 ---------------- */

  Inspector.prototype.section = function (id, title, inner) {
    var collapsed = !!this.state.collapsed[id];
    return '<section class="mm-insp-sec' + (collapsed ? ' mm-insp-sec--collapsed' : '') + '" data-sec="' + esc(id) + '">' +
      '<button type="button" class="mm-insp-sec-head" data-mm-act="toggle-section" data-sec="' + esc(id) +
        '" aria-expanded="' + (!collapsed) + '" title="折叠 / 展开">' +
        '<span class="mm-insp-sec-arrow" aria-hidden="true">' + (collapsed ? '▸' : '▾') + '</span>' +
        '<span class="mm-insp-sec-title">' + esc(title) + '</span>' +
      '</button>' +
      (collapsed ? '' : '<div class="mm-insp-sec-body">' + inner + '</div>') +
    '</section>';
  };

  Inspector.prototype.fieldLabel = function (label, actionsHtml) {
    return '<div class="mm-insp-field-head">' +
      '<span class="mm-insp-field-label">' + esc(label) + '</span>' +
      (actionsHtml ? '<span class="mm-insp-field-actions">' + actionsHtml + '</span>' : '') +
    '</div>';
  };

  Inspector.prototype.btn = function (act, label, opts) {
    opts = opts || {};
    var cls = 'mm-insp-btn' + (opts.cls ? ' ' + opts.cls : '');
    var attrs = ' type="button" data-mm-act="' + esc(act) + '"';
    if (opts.nodeId) attrs += ' data-node-id="' + esc(opts.nodeId) + '"';
    if (opts.edgeId) attrs += ' data-edge-id="' + esc(opts.edgeId) + '"';
    if (opts.value) attrs += ' data-value="' + esc(opts.value) + '"';
    if (opts.title) attrs += ' title="' + esc(opts.title) + '" aria-label="' + esc(opts.title) + '"';
    if (opts.disabled) attrs += ' disabled';
    return '<button class="' + cls + '"' + attrs + '>' + esc(label) + '</button>';
  };

  /* 选项按钮组（状态 / 优先级 / 形状 / 布局等） */
  Inspector.prototype.optionGroup = function (items, current, activeKey, opts) {
    opts = opts || {};
    var html = '<div class="mm-insp-chips" role="group" aria-label="' + esc(opts.aria || '') + '">';
    items.forEach(function (item) {
      var value = typeof item === 'string' ? item : item.value;
      var label = typeof item === 'string' ? item : (item.label || item.value);
      var on = current === value;
      html += '<button type="button" class="mm-insp-chip' + (on ? ' mm-insp-chip--on' : '') + '"' +
        ' data-mm-act="' + esc(activeKey) + '" data-value="' + esc(value) + '"' +
        (opts.nodeId ? ' data-node-id="' + esc(opts.nodeId) + '"' : '') +
        ' title="' + esc(label) + '">' + esc(label) + '</button>';
    });
    return html + '</div>';
  };

  /* ---------------- 单选节点面板 ---------------- */

  Inspector.prototype.renderNode = function (map, nodeId) {
    var node = findNode(map, nodeId);
    if (!node) return '<div class="mm-insp-empty">未找到节点</div>';

    var head = '<header class="mm-insp-head">' +
      '<div class="mm-insp-head-names">' +
        '<h3 class="mm-insp-head-title">' + esc(node.text || node.id) + '</h3>' +
        '<p class="mm-insp-head-subtitle">' + esc(node.id) + ' · 更新于 ' + esc(fmtTime(node.updatedAt)) + '</p>' +
      '</div></header>';

    /* —— 1. 内容 —— */
    var content = '';

    content += '<label class="mm-insp-field">' +
      this.fieldLabel('文本') +
      '<textarea class="mm-insp-in" rows="3" data-mm-field="text" data-node-id="' + esc(node.id) +
        '" placeholder="节点文本" maxlength="4000">' + esc(node.text) + '</textarea>' +
    '</label>';

    var notePreviewHtml = '';
    if (this.state.notePreview) {
      notePreviewHtml = '<div class="mm-insp-note-preview">' + mdPreview(node.note || '') + '</div>';
    }
    content += '<div class="mm-insp-field">' +
      this.fieldLabel('备注', this.btn('toggle-note-preview', this.state.notePreview ? '编辑' : '预览', { title: '切换 Markdown 预览' })) +
      '<textarea class="mm-insp-in" rows="3" data-mm-field="note" data-node-id="' + esc(node.id) +
        '" placeholder="支持简单 Markdown" maxlength="20000">' + esc(node.note || '') + '</textarea>' +
      notePreviewHtml +
    '</div>';

    /* 图标网格 */
    var iconGrid = '<div class="mm-insp-icon-grid" role="group" aria-label="内置图标">';
    icons().forEach(function (ic) {
      var on = node.icon === ic;
      iconGrid += '<button type="button" class="mm-insp-icon' + (on ? ' mm-insp-icon--on' : '') + '"' +
        ' data-mm-act="set-icon" data-node-id="' + esc(node.id) + '" data-value="' + esc(ic) +
        '" title="' + esc(ic) + '">' + esc(ic) + '</button>';
    });
    iconGrid += '</div>';
    content += '<div class="mm-insp-field">' +
      this.fieldLabel('图标') +
      iconGrid +
      '<div class="mm-insp-row">' +
        '<input class="mm-insp-in" data-mm-field="icon-custom" data-node-id="' + esc(node.id) +
          '" placeholder="自定义 emoji" maxlength="8" value="' + esc(node.icon && !icons().includes(node.icon) ? node.icon : '') + '">' +
        this.btn('clear-icon', '清除', { nodeId: node.id, title: '清除图标', cls: 'mm-insp-btn--ghost' }) +
      '</div>' +
    '</div>';

    content += '<label class="mm-insp-field">' +
      this.fieldLabel('超链接') +
      '<div class="mm-insp-row">' +
        '<input class="mm-insp-in" data-mm-field="link" data-node-id="' + esc(node.id) +
          '" placeholder="https://… 或 mailto:…" maxlength="2000" value="' + esc(node.link || '') + '">' +
      '</div>' +
    '</label>';

    /* 只读元信息 */
    content += '<div class="mm-insp-meta">' +
      '<div class="mm-insp-meta-row"><span>ID</span><code>' + esc(node.id) + '</code></div>' +
      '<div class="mm-insp-meta-row"><span>创建者</span><span>' + esc(node.createdBy || '—') + '</span></div>' +
      '<div class="mm-insp-meta-row"><span>更新时间</span><span>' + esc(fmtTime(node.updatedAt)) + '</span></div>' +
    '</div>';

    /* —— 2. 样式 —— */
    var style = '';

    style += '<div class="mm-insp-field">' + this.fieldLabel('形状') +
      this.optionGroup(listFrom(mmCore(), 'SHAPES', FALLBACK_SHAPES).map(function (s) {
        return { value: s, label: SHAPE_LABEL[s] || s };
      }), node.shape || 'rounded', 'set-shape', { nodeId: node.id, aria: '形状' }) +
    '</div>';

    /* 色板 */
    var swatches = '<div class="mm-insp-swatches" role="group" aria-label="填充色">';
    palette().forEach(function (p) {
      var value = p.hex || p.key;
      var on = node.color === value || node.color === p.key;
      swatches += '<button type="button" class="mm-insp-swatch' + (on ? ' mm-insp-swatch--on' : '') + '"' +
        ' data-mm-act="set-color" data-node-id="' + esc(node.id) + '" data-value="' + esc(value) + '"' +
        ' style="background:' + esc(value) + '" title="' + esc(p.label || p.key) + '"></button>';
    });
    swatches += '</div>';
    style += '<div class="mm-insp-field">' + this.fieldLabel('填充色') +
      swatches +
      '<div class="mm-insp-row">' +
        '<input type="color" class="mm-insp-color" data-mm-field="color-custom" data-node-id="' + esc(node.id) +
          '" value="' + (/^#[0-9a-fA-F]{6}$/.test(node.color || '') ? node.color : '#d97757') + '" title="自定义填充色">' +
        this.btn('clear-color', '清除', { nodeId: node.id, title: '恢复默认填充色', cls: 'mm-insp-btn--ghost' }) +
      '</div>' +
    '</div>';

    style += '<div class="mm-insp-field">' + this.fieldLabel('文字色') +
      '<div class="mm-insp-row">' +
        '<input type="color" class="mm-insp-color" data-mm-field="text-color" data-node-id="' + esc(node.id) +
          '" value="' + (/^#[0-9a-fA-F]{6}$/.test(node.textColor || '') ? node.textColor : '#141413') + '" title="自定义文字色">' +
        this.btn('clear-text-color', '清除', { nodeId: node.id, title: '恢复默认文字色', cls: 'mm-insp-btn--ghost' }) +
      '</div>' +
    '</div>';

    style += '<div class="mm-insp-field">' + this.fieldLabel('状态') +
      this.optionGroup(listFrom(mmCore(), 'STATUSES', FALLBACK_STATUSES).map(function (s) {
        return { value: s, label: STATUS_LABEL[s] || s };
      }), node.status || 'none', 'set-status', { nodeId: node.id, aria: '状态' }) +
    '</div>';

    style += '<div class="mm-insp-field">' + this.fieldLabel('优先级') +
      this.optionGroup(listFrom(mmCore(), 'PRIORITIES', FALLBACK_PRIORITIES).map(function (p) {
        return { value: p, label: PRIORITY_LABEL[p] || p };
      }), node.priority || 'none', 'set-priority', { nodeId: node.id, aria: '优先级' }) +
    '</div>';

    var progress = typeof node.progress === 'number' ? node.progress : 0;
    style += '<div class="mm-insp-field">' +
      this.fieldLabel('进度', '<span class="mm-insp-value">' + progress + '%</span>') +
      '<div class="mm-insp-row">' +
        '<input type="range" class="mm-insp-range" min="0" max="100" step="5" data-mm-field="progress" data-node-id="' + esc(node.id) + '" value="' + progress + '">' +
      '</div>' +
    '</div>';

    /* —— 3. 组织 —— */
    var org = '';

    var members = (this.host.getMembers ? this.host.getMembers() : []) || [];
    var assigneeVal = node.assignee || '';
    var memberOpts = '<option value="">无</option>';
    members.forEach(function (m) {
      var v = m.id || m.name;
      var on = assigneeVal && (assigneeVal === m.id || assigneeVal === m.name);
      memberOpts += '<option value="' + esc(v) + '"' + (on ? ' selected' : '') + '>' + esc(m.name || m.id) + '</option>';
    });
    org += '<label class="mm-insp-field">' + this.fieldLabel('负责人') +
      '<select class="mm-insp-in" data-mm-field="assignee" data-node-id="' + esc(node.id) + '">' + memberOpts + '</select>' +
    '</label>';

    var tasks = (this.host.getTasks ? this.host.getTasks() : []) || [];
    var taskOpts = '<option value="">无</option>';
    tasks.forEach(function (t) {
      var on = node.taskId === t.id;
      taskOpts += '<option value="' + esc(t.id) + '"' + (on ? ' selected' : '') + '>' +
        esc(t.subject || t.id) + (t.status ? '（' + esc(t.status) + '）' : '') + '</option>';
    });
    org += '<div class="mm-insp-field">' + this.fieldLabel('关联任务') +
      '<div class="mm-insp-row">' +
        '<select class="mm-insp-in" data-mm-field="task" data-node-id="' + esc(node.id) + '">' + taskOpts + '</select>' +
        this.btn('create-task', '创建任务', { nodeId: node.id, title: '从节点创建团队任务', cls: 'mm-insp-btn--ghost' }) +
      '</div>' +
    '</div>';

    /* 标签 chips */
    var tags = Array.isArray(node.tags) ? node.tags : [];
    var chips = '<div class="mm-insp-chips mm-insp-tags" role="list" aria-label="标签">';
    tags.forEach(function (tag, idx) {
      chips += '<span class="mm-insp-tag" role="listitem">' +
        '<span>' + esc(tag) + '</span>' +
        '<button type="button" class="mm-insp-tag-x" data-mm-act="remove-tag" data-node-id="' + esc(node.id) +
          '" data-value="' + esc(tag) + '" title="删除标签" aria-label="删除标签 ' + esc(tag) + '">✕</button>' +
      '</span>';
    });
    chips += '</div>';
    org += '<div class="mm-insp-field">' + this.fieldLabel('标签', '<span class="mm-insp-value">' + tags.length + '/' + TAG_LIMIT + '</span>') +
      chips +
      '<input class="mm-insp-in" data-mm-field="tag-input" data-node-id="' + esc(node.id) +
        '" placeholder="回车或逗号添加标签" maxlength="' + TAG_MAX_LEN + '" ' + (tags.length >= TAG_LIMIT ? 'disabled' : '') + '>' +
    '</div>';

    /* —— 4. 节点操作 —— */
    var actions = '<div class="mm-insp-actions">';
    actions += this.btn('add-child', '添加子节点', { nodeId: node.id, title: '添加子节点 (Tab)' });
    actions += this.btn('add-sibling', '添加同级', { nodeId: node.id, title: '添加同级节点 (Enter)' });
    actions += this.btn('move-up', '上移', { nodeId: node.id, title: '同级上移' });
    actions += this.btn('move-down', '下移', { nodeId: node.id, title: '同级下移' });
    actions += this.btn('outdent', '升级', { nodeId: node.id, title: '提升一级层级' });
    actions += this.btn('indent', '降级', { nodeId: node.id, title: '降为上一节点的子节点' });
    actions += this.btn('duplicate', '复制', { nodeId: node.id, title: '复制选中节点' });
    actions += this.btn('focus', '聚焦', { nodeId: node.id, title: '在画布中聚焦' });
    actions += this.btn('toggle-collapse', node.collapsed ? '展开' : '收起', { nodeId: node.id, title: '折叠 / 展开后代' });
    actions += this.btn('delete', '删除', { nodeId: node.id, title: '删除节点（含后代）', cls: 'mm-insp-btn--danger' });
    actions += '</div>';

    return head +
      this.section('content', '内容', content) +
      this.section('style', '样式', style) +
      this.section('org', '组织', org) +
      this.section('actions', '节点操作', actions);
  };

  /* ---------------- 多选面板 ---------------- */

  Inspector.prototype.renderMulti = function (map, ids) {
    var nodes = ids.map(function (id) { return findNode(map, id); }).filter(Boolean);
    var head = '<header class="mm-insp-head">' +
      '<h3 class="mm-insp-head-title">已选 ' + nodes.length + ' 个节点</h3>' +
      '<p class="mm-insp-head-subtitle">批量修改将应用到全部选中节点</p>' +
    '</header>';

    var body = '<div class="mm-insp-field">' + this.fieldLabel('批量状态') +
      this.optionGroup(listFrom(mmCore(), 'STATUSES', FALLBACK_STATUSES).map(function (s) {
        return { value: s, label: STATUS_LABEL[s] || s };
      }), '', 'batch-status', { aria: '批量状态' }) +
    '</div>';

    body += '<div class="mm-insp-field">' + this.fieldLabel('批量优先级') +
      this.optionGroup(listFrom(mmCore(), 'PRIORITIES', FALLBACK_PRIORITIES).map(function (p) {
        return { value: p, label: PRIORITY_LABEL[p] || p };
      }), '', 'batch-priority', { aria: '批量优先级' }) +
    '</div>';

    var swatches = '<div class="mm-insp-swatches" role="group" aria-label="批量填充色">';
    palette().forEach(function (p) {
      var value = p.hex || p.key;
      swatches += '<button type="button" class="mm-insp-swatch" data-mm-act="batch-color" data-value="' + esc(value) +
        '" style="background:' + esc(value) + '" title="' + esc(p.label || p.key) + '"></button>';
    });
    swatches += '</div>';
    body += '<div class="mm-insp-field">' + this.fieldLabel('批量填充色') + swatches +
      this.btn('batch-clear-color', '清除颜色', { title: '恢复默认填充色', cls: 'mm-insp-btn--ghost' }) +
    '</div>';

    body += '<div class="mm-insp-field">' + this.fieldLabel('添加标签') +
      '<input class="mm-insp-in" data-mm-field="batch-tag-input" placeholder="回车给全部节点添加标签" maxlength="' + TAG_MAX_LEN + '">' +
    '</div>';

    body += '<div class="mm-insp-actions">';
    body += this.btn('batch-collapse', '折叠', { title: '折叠全部选中节点' });
    body += this.btn('batch-expand', '展开', { title: '展开全部选中节点' });
    body += this.btn('duplicate', '复制', { title: '复制选中节点' });
    body += this.btn('focus', '聚焦', { title: '聚焦主选中节点' });
    body += this.btn('delete', '删除', { title: '删除选中节点', cls: 'mm-insp-btn--danger' });
    body += '</div>';

    return head + this.section('multi', '批量操作', body);
  };

  /* ---------------- 边面板 ---------------- */

  Inspector.prototype.renderEdge = function (map, edgeId) {
    var edge = findEdge(map, edgeId);
    if (!edge) return '<div class="mm-insp-empty">未找到连线</div>';

    var head = '<header class="mm-insp-head">' +
      '<h3 class="mm-insp-head-title">连线</h3>' +
      '<p class="mm-insp-head-subtitle">' + esc(edge.id) + '</p>' +
    '</header>';

    var body = '<label class="mm-insp-field">' + this.fieldLabel('标签') +
      '<input class="mm-insp-in" data-mm-field="label" data-edge-id="' + esc(edge.id) + '" value="' + esc(edge.label || '') + '" placeholder="连线标签">' +
    '</label>';

    var kinds = ['relation', 'dependency', 'flow'].map(function (k) {
      return { value: k, label: KIND_LABEL[k] || k };
    });
    body += '<label class="mm-insp-field">' + this.fieldLabel('类型') +
      '<select class="mm-insp-in" data-mm-field="kind" data-edge-id="' + esc(edge.id) + '">' +
      kinds.map(function (k) {
        return '<option value="' + esc(k.value) + '"' + (edge.kind === k.value ? ' selected' : '') + '>' + esc(k.label) + '</option>';
      }).join('') + '</select>' +
    '</label>';

    var styles = ['solid', 'dashed', 'dotted'].map(function (s) {
      return { value: s, label: EDGE_STYLE_LABEL[s] || s };
    });
    body += '<label class="mm-insp-field">' + this.fieldLabel('线型') +
      '<select class="mm-insp-in" data-mm-field="style" data-edge-id="' + esc(edge.id) + '">' +
      styles.map(function (s) {
        return '<option value="' + esc(s.value) + '"' + (edge.style === s.value ? ' selected' : '') + '>' + esc(s.label) + '</option>';
      }).join('') + '</select>' +
    '</label>';

    body += '<div class="mm-insp-field">' + this.fieldLabel('颜色') +
      '<div class="mm-insp-row">' +
        '<input type="color" class="mm-insp-color" data-mm-field="edge-color" data-edge-id="' + esc(edge.id) +
          '" value="' + (/^#[0-9a-fA-F]{6}$/.test(edge.color || '') ? edge.color : '#8a8880') + '" title="连线颜色">' +
        this.btn('clear-edge-color', '清除', { edgeId: edge.id, title: '恢复默认颜色', cls: 'mm-insp-btn--ghost' }) +
      '</div>' +
    '</div>';

    body += '<div class="mm-insp-switches">';
    body += '<label class="mm-insp-switch"><input type="checkbox" data-mm-field="arrow-start" data-edge-id="' + esc(edge.id) + '"' + (edge.arrowStart ? ' checked' : '') + '><span>起始端箭头</span></label>';
    body += '<label class="mm-insp-switch"><input type="checkbox" data-mm-field="arrow-end" data-edge-id="' + esc(edge.id) + '"' + (edge.arrowEnd ? ' checked' : '') + '><span>末端箭头</span></label>';
    body += '</div>';

    body += '<div class="mm-insp-actions">' +
      this.btn('delete-edge', '删除连线', { edgeId: edge.id, title: '删除该连线', cls: 'mm-insp-btn--danger' }) +
    '</div>';

    return head + this.section('edge', '连线属性', body);
  };

  /* ---------------- 导图属性面板（未选中） ---------------- */

  Inspector.prototype.renderMap = function (map) {
    var theme = Object.assign({
      preset: 'paper', accent: '#d97757', background: '#faf9f5', nodeFill: '#ffffff',
      textColor: '#141413', lineColor: '#8a8880', font: 'sans', scale: 1, shadows: true, rounded: true
    }, map.theme || {});
    var settings = Object.assign({
      autoLayout: true, connection: 'curve', grid: 'dots', snap: false,
      showMinimap: true, showOutline: false, showNotes: true, compact: false, nodeWidth: 220
    }, map.settings || {});

    var head = '<header class="mm-insp-head">' +
      '<h3 class="mm-insp-head-title">导图属性</h3>' +
      '<p class="mm-insp-head-subtitle">' + esc(map.title || '未命名导图') + ' · revision ' + esc(map.revision || 1) + '</p>' +
    '</header>';

    /* 基本 */
    var basic = '<label class="mm-insp-field">' + this.fieldLabel('标题') +
      '<input class="mm-insp-in" data-mm-field="map-title" maxlength="120" value="' + esc(map.title || '') + '">' +
    '</label>';
    basic += '<label class="mm-insp-field">' + this.fieldLabel('描述') +
      '<textarea class="mm-insp-in" rows="3" data-mm-field="map-description" maxlength="20000">' + esc(map.description || '') + '</textarea>' +
    '</label>';

    /* 布局 */
    var layout = '<div class="mm-insp-field">' + this.fieldLabel('布局') +
      this.optionGroup(listFrom(mmCore(), 'LAYOUTS', FALLBACK_LAYOUTS).map(function (l) {
        return { value: l, label: LAYOUT_LABEL[l] || l };
      }), map.layout || 'right', 'set-layout', { aria: '布局' }) +
    '</div>';

    layout += '<div class="mm-insp-field">' + this.fieldLabel('连接线型') +
      this.optionGroup(FALLBACK_CONNECTIONS.map(function (c) {
        return { value: c, label: CONNECTION_LABEL[c] || c };
      }), settings.connection, 'set-connection', { aria: '连接线型' }) +
    '</div>';

    layout += '<div class="mm-insp-field">' + this.fieldLabel('背景网格') +
      this.optionGroup(FALLBACK_GRIDS.map(function (g) {
        return { value: g, label: GRID_LABEL[g] || g };
      }), settings.grid, 'set-grid', { aria: '背景网格' }) +
    '</div>';

    layout += '<div class="mm-insp-switches">';
    layout += this.switchRow('autoLayout', '自动布局', settings.autoLayout, '调整节点位置时自动排布');
    layout += this.switchRow('snap', '吸附网格', settings.snap, '拖动节点时吸附 8px 网格');
    layout += this.switchRow('showMinimap', '显示缩略图', settings.showMinimap, '画布右下角小地图');
    layout += this.switchRow('showOutline', '显示大纲', settings.showOutline, '侧边大纲面板');
    layout += this.switchRow('showNotes', '显示备注', settings.showNotes, '节点上提示备注图标');
    layout += this.switchRow('compact', '紧凑模式', settings.compact, '缩小节点间距与内边距');
    layout += '</div>';

    layout += '<div class="mm-insp-field">' +
      this.fieldLabel('节点宽度', '<span class="mm-insp-value">' + settings.nodeWidth + 'px</span>') +
      '<div class="mm-insp-row"><input type="range" class="mm-insp-range" min="180" max="320" step="10" data-mm-field="node-width" value="' + settings.nodeWidth + '"></div>' +
    '</div>';

    /* 外观 */
    var appear = '<div class="mm-insp-field">' + this.fieldLabel('主题预设') + '<div class="mm-insp-themes">';
    Object.keys(THEME_PRESETS).forEach(function (name) {
      var t = THEME_PRESETS[name];
      var on = theme.preset === name;
      appear += '<button type="button" class="mm-insp-theme' + (on ? ' mm-insp-theme--on' : '') + '"' +
        ' data-mm-act="set-theme" data-value="' + esc(name) + '" title="' + esc(name) + '">' +
        '<span class="mm-insp-theme-swatches" style="background:' + esc(t.background) + '">' +
          '<span class="mm-insp-theme-dot" style="background:' + esc(t.accent) + '"></span>' +
          '<span class="mm-insp-theme-dot" style="background:' + esc(t.nodeFill) + '"></span>' +
          '<span class="mm-insp-theme-dot" style="background:' + esc(t.lineColor) + '"></span>' +
        '</span><span class="mm-insp-theme-name">' + esc(name) + '</span>' +
      '</button>';
    });
    appear += '</div></div>';

    appear += '<div class="mm-insp-field">' + this.fieldLabel('强调色') +
      '<div class="mm-insp-row"><input type="color" class="mm-insp-color" data-mm-field="map-accent" value="' + esc(theme.accent) + '" title="主题强调色"></div>' +
    '</div>';

    appear += '<label class="mm-insp-field">' + this.fieldLabel('字体') +
      '<select class="mm-insp-in" data-mm-field="map-font">' +
      FALLBACK_FONTS.map(function (f) {
        return '<option value="' + esc(f) + '"' + (theme.font === f ? ' selected' : '') + '>' + esc(FONT_LABEL[f] || f) + '</option>';
      }).join('') + '</select>' +
    '</label>';

    appear += '<div class="mm-insp-field">' +
      this.fieldLabel('缩放', '<span class="mm-insp-value">' + Math.round(theme.scale * 100) + '%</span>') +
      '<div class="mm-insp-row"><input type="range" class="mm-insp-range" min="0.75" max="1.5" step="0.05" data-mm-field="map-scale" value="' + theme.scale + '"></div>' +
    '</div>';

    appear += '<div class="mm-insp-switches">';
    appear += this.switchRow('shadows', '节点阴影', !!theme.shadows, '卡片投影');
    appear += this.switchRow('rounded', '圆角', !!theme.rounded, '圆角节点');
    appear += '</div>';

    /* 统计 */
    var st = normalizeStats(map);
    var stats = '<div class="mm-insp-stats">' +
      '<div class="mm-insp-stat"><span>节点</span><b>' + st.nodes + '</b></div>' +
      '<div class="mm-insp-stat"><span>连线</span><b>' + st.edges + '</b></div>' +
      '<div class="mm-insp-stat"><span>字数</span><b>' + st.words + '</b></div>' +
      '<div class="mm-insp-stat"><span>完成率</span><b>' + (st.nodes ? Math.round(st.done / st.nodes * 100) : 0) + '%</b></div>' +
      '<div class="mm-insp-stat"><span>平均进度</span><b>' + st.progressAvg + '%</b></div>' +
      '<div class="mm-insp-stat"><span>最大层级</span><b>' + st.maxDepth + '</b></div>' +
    '</div>';

    /* 数据 */
    var data = '<div class="mm-insp-actions">' +
      this.btn('open-import', '导入', { title: '导入 JSON / Markdown / OPML' }) +
      this.btn('open-export', '导出', { title: '导出 JSON / Markdown / SVG / PNG' }) +
      this.btn('delete-map', '删除本导图', { title: '删除当前导图', cls: 'mm-insp-btn--danger' }) +
    '</div>';

    return head +
      this.section('basic', '基本', basic) +
      this.section('layout', '布局与显示', layout) +
      this.section('appear', '外观', appear) +
      this.section('stats', '统计', stats) +
      this.section('data', '数据', data);
  };

  Inspector.prototype.switchRow = function (field, label, checked, hint) {
    return '<label class="mm-insp-switch">' +
      '<input type="checkbox" data-mm-field="' + esc(field) + '"' + (checked ? ' checked' : '') + '>' +
      '<span class="mm-insp-switch-text">' + esc(label) + (hint ? '<em>' + esc(hint) + '</em>' : '') + '</span>' +
    '</label>';
  };

  /* ---------------- 事件处理 ---------------- */

  Inspector.prototype.selectedIds = function () {
    var s = this.sel();
    return (s.nodes || []).slice();
  };

  Inspector.prototype.onClick = function (e) {
    var el = e.target.closest('[data-mm-act]');
    if (!el) return;
    var act = el.getAttribute('data-mm-act');
    var nodeId = el.getAttribute('data-node-id');
    var edgeId = el.getAttribute('data-edge-id');
    var value = el.getAttribute('data-value');
    var map = this.map();

    switch (act) {
      case 'toggle-section': {
        var sec = el.getAttribute('data-sec');
        this.state.collapsed[sec] = !this.state.collapsed[sec];
        this.render();
        return;
      }
      case 'toggle-note-preview':
        this.state.notePreview = !this.state.notePreview;
        this.render();
        return;
      case 'set-icon':
        this.commit([buildNodeOp(nodeId, { icon: value })], '设置图标');
        return;
      case 'clear-icon':
        this.commit([buildNodeOp(nodeId, { clear_fields: ['icon'] })], '清除图标');
        return;
      case 'set-shape':
        this.commit([buildNodeOp(nodeId, { shape: value })], '设置形状');
        return;
      case 'set-color':
        this.commit([buildNodeOp(nodeId, { color: value })], '设置填充色');
        return;
      case 'clear-color':
        this.commit([buildNodeOp(nodeId, { clear_fields: ['color'] })], '清除填充色');
        return;
      case 'clear-text-color':
        this.commit([buildNodeOp(nodeId, { clear_fields: ['text_color'] })], '清除文字色');
        return;
      case 'set-status':
        this.commit([buildNodeOp(nodeId, { status: value })], '设置状态');
        return;
      case 'set-priority':
        this.commit([buildNodeOp(nodeId, { priority: value })], '设置优先级');
        return;
      case 'remove-tag':
        this.removeTag(nodeId, value);
        return;
      case 'create-task':
        if (typeof this.host.createTaskFromNode === 'function') this.host.createTaskFromNode(nodeId);
        return;
      case 'add-child': this.actAddChild(nodeId); return;
      case 'add-sibling': this.actAddSibling(nodeId); return;
      case 'move-up': this.actMove(nodeId, -1); return;
      case 'move-down': this.actMove(nodeId, 1); return;
      case 'outdent': this.actOutdent(nodeId); return;
      case 'indent': this.actIndent(nodeId); return;
      case 'duplicate':
        if (typeof this.host.duplicateSelection === 'function') this.host.duplicateSelection();
        return;
      case 'focus': this.actFocus(nodeId || this.sel().primary || this.selectedIds()[0]); return;
      case 'toggle-collapse': this.actToggleCollapse(nodeId); return;
      case 'delete': this.actDelete(nodeId); return;
      case 'delete-edge':
        this.commit([{ op: 'delete_edge', edge_id: edgeId }], '删除连线');
        return;
      case 'clear-edge-color':
        this.commit([{ op: 'update_edge', edge_id: edgeId, clear_fields: ['color'] }], '清除连线颜色');
        return;

      /* 多选 */
      case 'batch-status': this.batchSet(this.selectedIds(), { status: value }, '批量设置状态'); return;
      case 'batch-priority': this.batchSet(this.selectedIds(), { priority: value }, '批量设置优先级'); return;
      case 'batch-color': this.batchSet(this.selectedIds(), { color: value }, '批量设置填充色'); return;
      case 'batch-clear-color':
        this.commit(this.selectedIds().map(function (id) { return buildNodeOp(id, { clear_fields: ['color'] }); }), '批量清除颜色');
        return;
      case 'batch-collapse': this.batchSet(this.selectedIds(), { collapsed: true }, '折叠节点'); return;
      case 'batch-expand': this.batchSet(this.selectedIds(), { collapsed: false }, '展开节点'); return;

      /* 导图属性 */
      case 'set-layout': this.applyMap({ layout: value }, '切换布局'); return;
      case 'set-connection':
        this.applyMap({ settings: Object.assign({}, this.map().settings || {}, { connection: value }) }, '设置连接线型');
        return;
      case 'set-grid':
        this.applyMap({ settings: Object.assign({}, this.map().settings || {}, { grid: value }) }, '设置背景网格');
        return;
      case 'set-theme': this.applyThemePreset(value); return;
      case 'open-import':
        if (typeof this.host.openImport === 'function') this.host.openImport();
        return;
      case 'open-export':
        if (typeof this.host.openExport === 'function') this.host.openExport();
        return;
      case 'delete-map':
        this.actDeleteMap();
        return;
      default:
        return;
    }
  };

  Inspector.prototype.onInput = function (e) {
    var el = e.target;
    var field = el.getAttribute('data-mm-field');
    if (!field) return;
    var nodeId = el.getAttribute('data-node-id');
    var edgeId = el.getAttribute('data-edge-id');
    var key = (nodeId || edgeId || '__map__') + ':' + field;

    switch (field) {
      case 'text':
      case 'note':
      case 'map-title':
      case 'map-description':
        this.flushDebounce(key);
        var self = this;
        this.state.debouncers[key] = setTimeout(function () {
          self.commitField(el, field, nodeId, edgeId);
        }, DEBOUNCE_MS);
        return;
      case 'tag-input':
      case 'batch-tag-input':
      case 'icon-custom':
      case 'link':
      case 'label':
        // 这些字段在 blur / 回车时提交，input 不写盘
        return;
      default:
        return;
    }
  };

  Inspector.prototype.onChange = function (e) {
    var el = e.target;
    var field = el.getAttribute('data-mm-field');
    if (!field) return;
    var nodeId = el.getAttribute('data-node-id');
    var edgeId = el.getAttribute('data-edge-id');
    this.commitField(el, field, nodeId, edgeId);
  };

  Inspector.prototype.onKeydown = function (e) {
    var el = e.target;
    var field = el.getAttribute('data-mm-field');
    if (!field) return;
    var nodeId = el.getAttribute('data-node-id');

    if (e.key === 'Enter' && field === 'tag-input') {
      e.preventDefault();
      this.addTag(nodeId, el.value);
      el.value = '';
      return;
    }
    if (e.key === 'Enter' && field === 'batch-tag-input') {
      e.preventDefault();
      this.batchAddTag(el.value);
      el.value = '';
      return;
    }
    if (e.key === 'Enter' && field === 'icon-custom') {
      e.preventDefault();
      this.commitIconCustom(nodeId, el.value);
      return;
    }
    if (e.key === 'Enter' && field === 'link') {
      // 链接输入回车即失焦提交
      el.blur();
      return;
    }
    if (e.key === 'Escape' && field === 'icon-custom') {
      el.value = '';
      return;
    }
  };

  /* 失焦时立即提交未 flush 的防抖字段 */
  Inspector.prototype.bindBlur = function () {
    var self = this;
    this._onBlur = function (e) {
      var el = e.target;
      var field = el.getAttribute('data-mm-field');
      if (!field) return;
      var nodeId = el.getAttribute('data-node-id');
      var edgeId = el.getAttribute('data-edge-id');
      self.flushDebounce((nodeId || edgeId || '__map__') + ':' + field);
      self.commitField(el, field, nodeId, edgeId);
    };
    this.container.addEventListener('blur', this._onBlur, true);
  };

  Inspector.prototype.commitField = function (el, field, nodeId, edgeId) {
    var value = el.type === 'checkbox' ? el.checked : el.value;
    var key = (nodeId || edgeId || '__map__') + ':' + field;
    if (this.state.lastCommitted[key] === value) return;

    if (nodeId) this.commitNodeField(field, nodeId, value);
    else if (edgeId) this.commitEdgeField(field, edgeId, value);
    else this.commitMapField(field, value);

    this.state.lastCommitted[key] = value;
  };

  Inspector.prototype.commitNodeField = function (field, nodeId, value) {
    switch (field) {
      case 'text':
        if (!value.trim()) { this.toastIf('节点文本不能为空'); return; }
        this.commit([buildNodeOp(nodeId, { text: value.trim() })], '修改节点文本');
        return;
      case 'note':
        this.commit([buildNodeOp(nodeId, { note: value })], '修改备注');
        return;
      case 'link': {
        var v = value.trim();
        if (!v) {
          this.commit([buildNodeOp(nodeId, { clear_fields: ['link'] })], '清除超链接');
        } else if (validLink(v)) {
          this.commit([buildNodeOp(nodeId, { link: v })], '设置超链接');
        } else {
          this.toastIf('链接仅支持 http/https/mailto');
        }
        return;
      }
      case 'assignee':
        this.commit([buildNodeOp(nodeId, { assignee: value || null })], '设置负责人');
        return;
      case 'task':
        this.commit([buildNodeOp(nodeId, { taskId: value || null })], '关联团队任务');
        return;
      case 'progress':
        this.commit([buildNodeOp(nodeId, { progress: Math.max(0, Math.min(100, Number(value) || 0)) })], '设置进度');
        return;
      case 'color-custom':
        this.commit([buildNodeOp(nodeId, { color: value })], '设置自定义填充色');
        return;
      case 'text-color':
        this.commit([buildNodeOp(nodeId, { textColor: value })], '设置文字色');
        return;
      default:
        return;
    }
  };

  Inspector.prototype.commitEdgeField = function (field, edgeId, value) {
    switch (field) {
      case 'label':
        this.commit([{ op: 'update_edge', edge_id: edgeId, label: value.trim() }], '修改连线标签');
        return;
      case 'kind':
        this.commit([{ op: 'update_edge', edge_id: edgeId, kind: value }], '设置连线类型');
        return;
      case 'style':
        this.commit([{ op: 'update_edge', edge_id: edgeId, style: value }], '设置连线线型');
        return;
      case 'edge-color':
        this.commit([{ op: 'update_edge', edge_id: edgeId, color: value }], '设置连线颜色');
        return;
      case 'arrow-start':
        this.commit([{ op: 'update_edge', edge_id: edgeId, arrow_start: !!value }], '切换箭头');
        return;
      case 'arrow-end':
        this.commit([{ op: 'update_edge', edge_id: edgeId, arrow_end: !!value }], '切换箭头');
        return;
      default:
        return;
    }
  };

  Inspector.prototype.commitMapField = function (field, value) {
    function patchSettings(patch) {
      this.applyMap({ settings: Object.assign({}, this.map().settings || {}, patch) }, '更新导图设置');
    }
    function patchTheme(patch) {
      this.applyMap({ theme: Object.assign({}, this.map().theme || {}, patch) }, '更新导图外观');
    }
    switch (field) {
      case 'map-title':
        if (!value.trim()) { this.toastIf('导图标题不能为空'); return; }
        this.applyMap({ title: value.trim() }, '修改导图标题');
        return;
      case 'map-description':
        this.applyMap({ description: value }, '修改导图描述');
        return;
      case 'autoLayout':
        patchSettings.call(this, { autoLayout: !!value }); return;
      case 'snap':
        patchSettings.call(this, { snap: !!value }); return;
      case 'showMinimap':
        patchSettings.call(this, { showMinimap: !!value }); return;
      case 'showOutline':
        patchSettings.call(this, { showOutline: !!value }); return;
      case 'showNotes':
        patchSettings.call(this, { showNotes: !!value }); return;
      case 'compact':
        patchSettings.call(this, { compact: !!value }); return;
      case 'node-width':
        patchSettings.call(this, { nodeWidth: Math.max(180, Math.min(320, Number(value) || 220)) }); return;
      case 'map-accent':
        patchTheme.call(this, { accent: value }); return;
      case 'map-font':
        patchTheme.call(this, { font: value }); return;
      case 'map-scale':
        patchTheme.call(this, { scale: Math.max(0.75, Math.min(1.5, Number(value) || 1)) }); return;
      case 'shadows':
        patchTheme.call(this, { shadows: !!value }); return;
      case 'rounded':
        patchTheme.call(this, { rounded: !!value }); return;
      default:
        return;
    }
  };

  Inspector.prototype.applyMap = function (patch, label) {
    var op = { op: 'update_map' };
    Object.keys(patch).forEach(function (k) { op[k] = patch[k]; });
    this.commit([op], label);
  };

  Inspector.prototype.applyThemePreset = function (name) {
    var preset = THEME_PRESETS[name] || THEME_PRESETS.paper;
    var theme = Object.assign({}, this.map().theme || {}, preset, { preset: name });
    this.commit([{ op: 'update_map', theme: theme }], '应用主题「' + name + '」');
  };

  Inspector.prototype.addTag = function (nodeId, raw) {
    var tag = String(raw || '').trim().replace(/,+$/, '').trim();
    if (!tag) return;
    var node = findNode(this.map(), nodeId);
    if (!node) return;
    var tags = (node.tags || []).slice();
    if (tags.includes(tag)) return;
    if (tags.length >= TAG_LIMIT) { this.toastIf('标签最多 ' + TAG_LIMIT + ' 个'); return; }
    if (tag.length > TAG_MAX_LEN) tag = tag.slice(0, TAG_MAX_LEN);
    tags.push(tag);
    this.commit([buildNodeOp(nodeId, { tags: tags })], '添加标签「' + tag + '」');
  };

  Inspector.prototype.removeTag = function (nodeId, tag) {
    var node = findNode(this.map(), nodeId);
    if (!node) return;
    var tags = (node.tags || []).filter(function (t) { return t !== tag; });
    this.commit([buildNodeOp(nodeId, { tags: tags })], '删除标签「' + tag + '」');
  };

  Inspector.prototype.batchAddTag = function (raw) {
    var tag = String(raw || '').trim().replace(/,+$/, '').trim();
    if (!tag) return;
    var ids = this.sel().nodes || [];
    var ops = ids.map(function (id) {
      var node = findNode(this.map(), id);
      var tags = (node && node.tags || []).slice();
      if (!tags.includes(tag) && tags.length < TAG_LIMIT) tags.push(tag);
      return buildNodeOp(id, { tags: tags });
    }, this);
    this.commit(ops, '批量添加标签「' + tag + '」');
  };

  Inspector.prototype.batchSet = function (ids, patch, label) {
    var ops = ids.map(function (id) { return buildNodeOp(id, patch); });
    this.commit(ops, label);
  };

  Inspector.prototype.commitIconCustom = function (nodeId, raw) {
    var v = String(raw || '').trim();
    if (!v) {
      this.commit([buildNodeOp(nodeId, { clear_fields: ['icon'] })], '清除图标');
    } else {
      this.commit([buildNodeOp(nodeId, { icon: v.slice(0, 8) })], '设置自定义图标');
    }
  };

  /* ---- 节点结构动作（优先 host 方法，缺失时回退 ops） ---- */

  Inspector.prototype.actAddChild = function (nodeId) {
    if (typeof this.host.addChild === 'function') { this.host.addChild(nodeId); return; }
    this.commit([{ op: 'add_node', parent_id: nodeId, text: '新节点' }], '添加子节点');
  };

  Inspector.prototype.actAddSibling = function (nodeId) {
    if (typeof this.host.addSibling === 'function') { this.host.addSibling(nodeId); return; }
    var node = findNode(this.map(), nodeId);
    this.commit([{ op: 'add_node', parent_id: node ? node.parentId : null, text: '新节点' }], '添加同级节点');
  };

  Inspector.prototype.actMove = function (nodeId, dir) {
    if (typeof this.host.moveSibling === 'function') { this.host.moveSibling(nodeId, dir); return; }
    var map = this.map();
    var node = findNode(map, nodeId);
    if (!node) return;
    var sibs = childrenOf(map, node.parentId);
    var i = sibs.findIndex(function (n) { return n.id === nodeId; });
    var j = i + dir;
    if (i < 0 || j < 0 || j >= sibs.length) return;
    this.commit([{ op: 'move_node', node_id: nodeId, new_parent_id: node.parentId, index: j }], dir < 0 ? '上移' : '下移');
  };

  Inspector.prototype.actOutdent = function (nodeId) {
    if (typeof this.host.outdent === 'function') { this.host.outdent(nodeId); return; }
    var map = this.map();
    var node = findNode(map, nodeId);
    if (!node || !node.parentId) return;
    var parent = findNode(map, node.parentId);
    if (!parent) return;
    this.commit([{ op: 'move_node', node_id: nodeId, new_parent_id: parent.parentId }], '升级节点');
  };

  Inspector.prototype.actIndent = function (nodeId) {
    if (typeof this.host.indent === 'function') { this.host.indent(nodeId); return; }
    var map = this.map();
    var node = findNode(map, nodeId);
    if (!node) return;
    var sibs = childrenOf(map, node.parentId).filter(function (n) { return n.id !== nodeId; });
    var prev = sibs[sibs.length - 1];
    if (prev) this.commit([{ op: 'move_node', node_id: nodeId, new_parent_id: prev.id }], '降级节点');
  };

  Inspector.prototype.actToggleCollapse = function (nodeId) {
    var node = findNode(this.map(), nodeId);
    if (!node) return;
    this.commit([buildNodeOp(nodeId, { collapsed: !node.collapsed })], node.collapsed ? '展开节点' : '折叠节点');
  };

  Inspector.prototype.actFocus = function (nodeId) {
    if (typeof this.host.focusNode === 'function') this.host.focusNode(nodeId);
  };

  Inspector.prototype.actDelete = function (nodeId) {
    if (typeof this.host.deleteSelection === 'function') { this.host.deleteSelection(); return; }
    if (nodeId) this.commit([{ op: 'delete_node', node_id: nodeId, cascade: true }], '删除节点');
  };

  Inspector.prototype.actDeleteMap = function () {
    var self = this;
    if (typeof this.host.deleteMap !== 'function') return;
    if (typeof this.host.confirmBox === 'function') {
      var ok = this.host.confirmBox('确定删除当前导图吗？此操作不可撤销。');
      if (ok && typeof ok.then === 'function') {
        ok.then(function (v) { if (v) self.host.deleteMap(); }).catch(function () {});
      } else if (ok) {
        this.host.deleteMap();
      }
    } else {
      this.host.deleteMap();
    }
  };

  Inspector.prototype.toastIf = function (msg) {
    if (this.host && typeof this.host.toast === 'function') this.host.toast(msg, 'warn');
  };

  /* ================================================================== */
  /* 大纲控制器                                                          */
  /* ================================================================== */

  function Outline(container, host) {
    this.container = container;
    this.host = host;
    this.state = { collapsed: Object.create(null), showAll: false, editing: null, draft: '', destroyed: false };
    var self = this;
    this._onClick = function (e) { self.onClick(e); };
    this._onDblClick = function (e) { self.onDblClick(e); };
    this._onKeydown = function (e) { self.onKeydown(e); };
    this._onInput = function (e) { self.onInput(e); };
    this._onBlur = function (e) { self.onBlur(e); };
    container.addEventListener('click', this._onClick);
    container.addEventListener('dblclick', this._onDblClick);
    container.addEventListener('keydown', this._onKeydown);
    container.addEventListener('input', this._onInput);
    container.addEventListener('blur', this._onBlur, true);
  }

  Outline.prototype.map = function () { return this.host.getMap ? this.host.getMap() : null; };

  Outline.prototype.render = function () {
    if (this.state.destroyed) return;
    var map = this.map();
    var html = '<div class="mm-outline">' +
      '<div class="mm-outline-head">' +
        '<span class="mm-outline-title">大纲</span>' +
        '<button type="button" class="mm-insp-btn--ghost" data-mm-act="outline-toggle-all"' +
          (this.state.showAll ? ' data-on="true"' : '') + '>' + (this.state.showAll ? '仅显示未折叠' : '显示全部') + '</button>' +
      '</div>';

    if (!map || !Array.isArray(map.nodes) || !map.nodes.length) {
      html += '<div class="mm-outline-empty">导图暂无节点</div>';
    } else {
      var root = findNode(map, map.rootId) || map.nodes.find(function (n) { return !n.parentId; });
      if (!root) {
        html += '<div class="mm-outline-empty">未找到根节点</div>';
      } else {
        var lines = [];
        this.treeRows(map, root, 0, lines);
        html += '<div class="mm-outline-tree" role="tree">' + lines.join('') + '</div>';
      }
    }
    html += '</div>';
    this.container.innerHTML = html;
  };

  Outline.prototype.treeRows = function (map, node, depth, lines) {
    var kids = childrenOf(map, node.id);
    var hasKids = kids.length > 0;
    var collapsed = !this.state.showAll && !!this.state.collapsed[node.id];
    var editing = this.state.editing === node.id;

    var statusDot = node.status && node.status !== 'none'
      ? '<span class="mm-outline-dot" data-status="' + esc(node.status) + '" title="' + esc(STATUS_LABEL[node.status] || node.status) + '"></span>'
      : '';
    var taskBadge = node.taskId ? '<span class="mm-outline-badge" title="关联团队任务">任务</span>' : '';
    var count = hasKids ? '<span class="mm-outline-count">' + kids.length + '</span>' : '';
    var sel = this.host.getSelection ? this.host.getSelection() : null;
    var selected = !!(sel && (sel.primary === node.id || (sel.nodes || []).indexOf(node.id) >= 0));

    var rowInner;
    if (editing) {
      rowInner = '<input class="mm-insp-in mm-outline-input" data-mm-field="outline-rename" data-node-id="' + esc(node.id) +
        '" value="' + esc(this.state.draft != null ? this.state.draft : (node.text || '')) + '" maxlength="4000">';
    } else {
      rowInner = '<span class="mm-outline-label">' + statusDot + esc(node.text || node.id) + taskBadge + count + '</span>';
    }

    var toggle = hasKids
      ? '<button type="button" class="mm-outline-toggle" data-mm-act="outline-toggle" data-node-id="' + esc(node.id) +
        '" aria-label="' + (collapsed ? '展开' : '折叠') + '">' + (collapsed ? '▸' : '▾') + '</button>'
      : '<span class="mm-outline-toggle mm-outline-toggle--leaf"></span>';

    lines.push('<div class="mm-outline-row' + (selected ? ' is-selected' : '') + (editing ? ' mm-outline-row--edit' : '') +
      '" role="treeitem" aria-selected="' + (selected ? 'true' : 'false') + '" aria-expanded="' + (!collapsed) +
      '" data-node-id="' + esc(node.id) + '" style="padding-left:' + (depth * 14 + 6) + 'px">' +
      toggle + rowInner + '</div>');

    if (hasKids && !collapsed) {
      var self = this;
      kids.forEach(function (k) { self.treeRows(map, k, depth + 1, lines); });
    }
  };

  Outline.prototype.onClick = function (e) {
    var toggle = e.target.closest('[data-mm-act="outline-toggle"]');
    if (toggle) {
      var id = toggle.getAttribute('data-node-id');
      this.state.collapsed[id] = !this.state.collapsed[id];
      this.render();
      return;
    }
    var all = e.target.closest('[data-mm-act="outline-toggle-all"]');
    if (all) {
      this.state.showAll = !this.state.showAll;
      this.render();
      return;
    }
    var row = e.target.closest('.mm-outline-row');
    if (!row || e.target.closest('input,button')) return;
    var id = row.getAttribute('data-node-id');
    if (!id) return;
    if (typeof this.host.setSelection === 'function') {
      this.host.setSelection({ nodes: [id], edges: [], primary: id });
    }
    if (typeof this.host.focusNode === 'function') this.host.focusNode(id);
    this.render();
  };

  Outline.prototype.editNode = function (id) {
    var node = findNode(this.map(), id);
    if (!node) return;
    this.state.editing = id;
    this.state.draft = node.text || '';
    this.render();
    var input = this.container.querySelector('[data-mm-field="outline-rename"]');
    if (input) { input.focus(); input.setSelectionRange(input.value.length, input.value.length); }
  };

  Outline.prototype.isEditing = function () { return this.state.editing != null; };

  Outline.prototype.onDblClick = function (e) {
    var row = e.target.closest('.mm-outline-row');
    if (!row || e.target.closest('input')) return;
    this.editNode(row.getAttribute('data-node-id'));
  };

  Outline.prototype.onInput = function (e) {
    var el = e.target;
    if (el.getAttribute('data-mm-field') === 'outline-rename') {
      this.state.draft = el.value;
    }
  };

  Outline.prototype.onBlur = function (e) {
    var el = e.target;
    if (el.getAttribute('data-mm-field') !== 'outline-rename') return;
    var id = el.getAttribute('data-node-id');
    this.commitRename(id, el.value);
  };

  Outline.prototype.onKeydown = function (e) {
    var el = e.target;
    if (el.getAttribute('data-mm-field') !== 'outline-rename') return;
    var id = el.getAttribute('data-node-id');
    if (e.key === 'Enter') {
      e.preventDefault();
      this.commitRename(id, el.value);
    } else if (e.key === 'Escape') {
      e.preventDefault();
      this.state.editing = null;
      this.state.draft = '';
      this.render();
    }
  };

  Outline.prototype.commitRename = function (id, raw) {
    // 防止 Enter 提交后 applyOps 的乐观重绘把输入框移出 DOM，触发 blur 再次提交。
    if (this.state.editing !== id) return;
    var v = String(raw || '').trim();
    var node = findNode(this.map(), id);
    if (!node) return;
    this.state.editing = null;
    this.state.draft = '';
    if (!v) { this.render(); return; }
    if (v === (node.text || '')) { this.render(); return; }
    if (this.host.applyOps) {
      var r = this.host.applyOps([{ op: 'update_node', node_id: id, text: v }], { label: '大纲重命名', history: true });
      if (r && typeof r.catch === 'function') {
        r.catch(function (err) {
          if (this.host && typeof this.host.toast === 'function') {
            this.host.toast((err && err.message) || String(err), 'error');
          }
        }.bind(this));
      }
    }
    this.render();
  };

  Outline.prototype.destroy = function () {
    this.state.destroyed = true;
    this.container.removeEventListener('click', this._onClick);
    this.container.removeEventListener('dblclick', this._onDblClick);
    this.container.removeEventListener('keydown', this._onKeydown);
    this.container.removeEventListener('input', this._onInput);
    this.container.removeEventListener('blur', this._onBlur, true);
    this.container.innerHTML = '';
  };

  /* ---------------- 对外工厂 ---------------- */

  function create(container, host) {
    var inspector = new Inspector(container, host);
    inspector.bindBlur();
    return {
      render: function () { inspector.render(); },
      destroy: function () { inspector.destroy(); },
      focusField: function (name) { inspector.focusField(name); },
      setBusy: function (b) { inspector.setBusy(b); }
    };
  }

  function createOutline(container, host) {
    var outline = new Outline(container, host);
    outline.render();
    return {
      render: function () { outline.render(); },
      editNode: function (id) { outline.editNode(id); },
      isEditing: function () { return outline.isEditing(); },
      destroy: function () { outline.destroy(); }
    };
  }

  function renderOutline(container, host) {
    var outline = new Outline(container, host);
    outline.render();
    return outline;
  }

  return {
    create: create,
    createOutline: createOutline,
    renderOutline: renderOutline
  };
});
