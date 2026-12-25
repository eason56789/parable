/*!
 * Parable 团队页思维导图 — 画布控制器 (web/mm/canvas.js)
 *
 * 经典脚本 IIFE，挂载到 window.MM.Canvas；不依赖任何第三方库。
 * 契约：docs/design/team-mindmap.md §5.2。
 * 视口数学与「拖拽期间直接改 DOM、松手提交」模式参考 MeowCode HarnessEditor。
 *
 * 依赖：MM.core（尺寸估算 / 布局 / 防环 / 路径等纯函数）；host 接口见契约 §5.2。
 * 所有用户文本一律走 textContent / escHtml，禁止拼 innerHTML。
 */
(function (root) {
  "use strict";

  var MM = (root.MM = root.MM || {});
  var core = MM.core || null;

  var NODE_W_DEFAULT = 220;
  var MIN_ZOOM = 0.2;
  var MAX_ZOOM = 3.0;
  var MARQUEE_THRESHOLD = 4;
  var SNAP = 8;
  var FLASH_MS = 1600;

  var SVG_NS = "http://www.w3.org/2000/svg";

  // ---------------------------------------------------------------------------
  // 纯函数辅助（导出便于 Node 测试）
  // ---------------------------------------------------------------------------

  function clamp(v, lo, hi) {
    return v < lo ? lo : v > hi ? hi : v;
  }

  function escHtml(str) {
    return String(str == null ? "" : str)
      .replace(/&/g, "&amp;")
      .replace(/</g, "&lt;")
      .replace(/>/g, "&gt;")
      .replace(/"/g, "&quot;")
      .replace(/'/g, "&#39;");
  }

  function nodeMapOf(map) {
    var out = {};
    if (!map || !Array.isArray(map.nodes)) return out;
    for (var i = 0; i < map.nodes.length; i++) out[map.nodes[i].id] = map.nodes[i];
    return out;
  }

  function childrenOf(map, parentId) {
    if (!map || !Array.isArray(map.nodes)) return [];
    return map.nodes.filter(function (n) { return n.parentId === parentId; });
  }

  /** 估算节点尺寸；优先 MM.core，缺失时本地兜底（不与 core 语义冲突）。 */
  function sizeOf(node, settings) {
    if (core && typeof core.nodeSize === "function") {
      var s = core.nodeSize(node, settings);
      if (s && s.w) return { w: s.w, h: s.h || 60 };
    }
    if (core && typeof core.estimateNodeSize === "function") {
      var s2 = core.estimateNodeSize(node, settings);
      if (s2 && s2.w) return { w: s2.w, h: s2.h || 60 };
    }
    var w = (settings && settings.nodeWidth) || NODE_W_DEFAULT;
    var text = String(node.text || "");
    var charsPerLine = Math.max(8, Math.floor(w / 8));
    var lines = Math.max(1, Math.ceil(text.length / charsPerLine));
    var h = 14 + lines * 18 + 8; // 文本行
    if (node.note) h += 18;
    if (node.link) h += 18;
    if (Array.isArray(node.tags) && node.tags.length) h += 22;
    if (typeof node.progress === "number" && node.progress > 0) h += 12;
    return { w: w, h: Math.max(44, h) };
  }

  /**
   * 矩形到矩形的连线 path（纯函数，可导出测试）。
   * @param {{x,y,w,h}} a 源矩形
   * @param {{x,y,w,h}} b 目标矩形
   * @param {string} layout right|left|both|org|radial|fishbone
   * @param {string} connection curve|elbow|straight|tapered
   * @returns {{d:string,labelX:number,labelY:number,sx:number,sy:number,tx:number,ty:number}}
   */
  function edgePathBetween(a, b, layout, connection) {
    var ac = { x: a.x + a.w / 2, y: a.y + a.h / 2 };
    var bc = { x: b.x + b.w / 2, y: b.y + b.h / 2 };
    layout = layout || "right";
    connection = connection || "curve";

    var side; // right | left | top | bottom
    if (layout === "left") side = "left";
    else if (layout === "org") side = "bottom";
    else if (layout === "radial" || layout === "fishbone") {
      side = Math.abs(bc.x - ac.x) >= Math.abs(bc.y - ac.y)
        ? (bc.x >= ac.x ? "right" : "left")
        : (bc.y >= ac.y ? "bottom" : "top");
    } else if (layout === "both") {
      side = bc.x >= ac.x ? "right" : "left";
    } else {
      side = "right";
    }

    function exitPoint(rect, s) {
      if (s === "right") return { x: rect.x + rect.w, y: rect.y + rect.h / 2 };
      if (s === "left") return { x: rect.x, y: rect.y + rect.h / 2 };
      if (s === "bottom") return { x: rect.x + rect.w / 2, y: rect.y + rect.h };
      return { x: rect.x + rect.w / 2, y: rect.y }; // top
    }
    function enterPoint(rect, s) {
      if (s === "right") return { x: rect.x + rect.w, y: rect.y + rect.h / 2 };
      if (s === "left") return { x: rect.x, y: rect.y + rect.h / 2 };
      if (s === "bottom") return { x: rect.x + rect.w / 2, y: rect.y + rect.h };
      return { x: rect.x + rect.w / 2, y: rect.y };
    }

    var sa = exitPoint(a, side);
    var sb = enterPoint(b, side === "right" ? "left" : side === "left" ? "right" : side === "bottom" ? "top" : "bottom");

    var d;
    if (connection === "straight") {
      d = "M " + sa.x + " " + sa.y + " L " + sb.x + " " + sb.y;
    } else if (connection === "elbow") {
      var mx = (sa.x + sb.x) / 2;
      d = "M " + sa.x + " " + sa.y + " L " + mx + " " + sa.y + " L " + mx + " " + sb.y + " L " + sb.x + " " + sb.y;
    } else {
      // curve / tapered：水平三次贝塞尔
      var dx = Math.abs(sb.x - sa.x);
      var c = Math.max(30, dx * 0.5);
      var h1 = side === "right" || side === "left" ? c : 0;
      var h2 = side === "bottom" || side === "top" ? c : 0;
      d = "M " + sa.x + " " + sa.y +
        " C " + (sa.x + h1) + " " + (sa.y + h2) + ", " + (sb.x - h1) + " " + (sb.y - h2) + ", " + sb.x + " " + sb.y;
    }

    return {
      d: d,
      labelX: (sa.x + sb.x) / 2,
      labelY: (sa.y + sb.y) / 2 - 6,
      sx: sa.x, sy: sa.y, tx: sb.x, ty: sb.y
    };
  }

  // ---------------------------------------------------------------------------
  // 画布实例
  // ---------------------------------------------------------------------------

  function create(hostEl, host) {
    host = host || {};

    var el = hostEl;
    el.classList.add("mm-canvas");
    el.setAttribute("tabindex", "0");

    var state = {
      map: null,
      settings: { autoLayout: true, connection: "curve", grid: "dots", snap: false, showMinimap: true, nodeWidth: NODE_W_DEFAULT },
      layout: null,          // core.layoutMap 结果
      rects: {},             // id -> {x,y,w,h}
      visible: {},           // id -> true（未折叠层级）
      view: { x: 0, y: 0, zoom: 1 },
      selection: { nodes: [], edges: [], primary: null },
      highlight: { ids: [], dim: false, query: "" },
      presenting: false,
      connectFrom: null,     // 点选连线模式的 source 节点 id
      editing: null,         // { nodeId, textarea, cancelled }
      spaceDown: false,
      flashTimers: []
    };

    var listeners = [];    // 需在 destroy 时移除的 [target, type, fn, opts]
    var docListeners = []; // document 级监听
    var interaction = null;

    // ---- DOM 骨架 -----------------------------------------------------------

    var bg = el.appendChild(document.createElement("div"));
    bg.className = "mm-canvas-bg";

    var world = el.appendChild(document.createElement("div"));
    world.className = "mm-world";

    var svg = document.createElementNS(SVG_NS, "svg");
    svg.setAttribute("class", "mm-edge-layer");
    svg.setAttribute("aria-hidden", "true");
    world.appendChild(svg);

    var nodeLayer = world.appendChild(document.createElement("div"));
    nodeLayer.className = "mm-node-layer";

    var ghost = document.createElementNS(SVG_NS, "svg");
    ghost.setAttribute("class", "mm-ghost");
    ghost.setAttribute("aria-hidden", "true");
    el.appendChild(ghost);
    var ghostG = document.createElementNS(SVG_NS, "g");
    ghost.appendChild(ghostG);

    var marquee = el.appendChild(document.createElement("div"));
    marquee.className = "mm-marquee";
    marquee.style.display = "none";

    var minimap = el.appendChild(document.createElement("div"));
    minimap.className = "mm-minimap";

    var zoomCtl = el.appendChild(document.createElement("div"));
    zoomCtl.className = "mm-zoom-ctl";

    var breadcrumb = el.appendChild(document.createElement("div"));
    breadcrumb.className = "mm-breadcrumb";

    var hint = el.appendChild(document.createElement("div"));
    hint.className = "mm-canvas-hint";

    // 箭头 marker（灰底默认 + 关系色复用）
    (function buildDefs() {
      var defs = document.createElementNS(SVG_NS, "defs");
      defs.innerHTML =
        '<marker id="mm-arrow" viewBox="0 0 8 8" refX="7" refY="4" markerWidth="7" markerHeight="7" orient="auto-start-reverse">' +
        '<path d="M 0 0 L 8 4 L 0 8 z" fill="#8a8880"></path></marker>' +
        '<marker id="mm-arrow-rel" viewBox="0 0 8 8" refX="7" refY="4" markerWidth="7" markerHeight="7" orient="auto-start-reverse">' +
        '<path d="M 0 0 L 8 4 L 0 8 z" fill="context-stroke"></path></marker>';
      svg.insertBefore(defs, svg.firstChild);
    })();

    // ---- 工具 ---------------------------------------------------------------

    function on(target, type, fn, opts) {
      target.addEventListener(type, fn, opts);
      listeners.push([target, type, fn, opts]);
    }
    function onDoc(type, fn) {
      document.addEventListener(type, fn);
      docListeners.push([type, fn]);
    }
    function offDocAll() {
      for (var i = 0; i < docListeners.length; i++) document.removeEventListener(docListeners[i][0], docListeners[i][1]);
      docListeners = [];
    }

    function toast(msg) {
      if (typeof host.toast === "function") host.toast(msg);
      else if (typeof console !== "undefined" && console.warn) console.warn("[mm-canvas]", msg);
    }

    function getMap() { return state.map; }

    function settings() {
      var s = (state.map && state.map.settings) || {};
      return {
        autoLayout: s.autoLayout !== false,
        connection: s.connection || "curve",
        grid: s.grid || "dots",
        snap: s.snap === true,
        showMinimap: s.showMinimap !== false,
        compact: s.compact === true,
        nodeWidth: s.nodeWidth || NODE_W_DEFAULT
      };
    }

    function nodeById(id) {
      var m = nodeMapOf(state.map);
      return m[id] || null;
    }

    function rectOf(id) { return state.rects[id] || null; }

    function toWorld(clientX, clientY) {
      var r = el.getBoundingClientRect();
      var px = clientX - r.left;
      var py = clientY - r.top;
      var v = state.view;
      return { x: (px - v.x) / v.zoom, y: (py - v.y) / v.zoom };
    }

    // ---- 视口 ---------------------------------------------------------------

    function applyViewportDom() {
      var v = state.view;
      world.style.transform = "translate(" + v.x + "px," + v.y + "px) scale(" + v.zoom + ")";
      ghostG.setAttribute("transform", "translate(" + v.x + "," + v.y + ") scale(" + v.zoom + ")");
      var s = settings();
      if (s.grid === "dots" || s.grid === "lines") {
        var size = 22 * v.zoom;
        bg.style.backgroundSize = size + "px " + size + "px";
        bg.style.backgroundPosition = v.x + "px " + v.y + "px";
      }
      var pct = Math.round(v.zoom * 100) + "%";
      var label = zoomCtl.querySelector(".mm-zoom-pct");
      if (label) label.textContent = pct;
      renderMinimap();
    }

    function setViewport(v) {
      var zoom = clamp(v.zoom == null ? state.view.zoom : v.zoom, MIN_ZOOM, MAX_ZOOM);
      state.view = { x: v.x, y: v.y, zoom: zoom };
      if (typeof host.setView === "function") { try { host.setView({ x: v.x, y: v.y, zoom: zoom }); } catch (e) {} }
      applyViewportDom();
    }

    function getViewport() {
      return { x: state.view.x, y: state.view.y, zoom: state.view.zoom };
    }

    function zoomBy(factor, center) {
      var v = state.view;
      var r = el.getBoundingClientRect();
      var px = center ? center.x : r.width / 2;
      var py = center ? center.y : r.height / 2;
      var zoom = clamp(v.zoom * factor, MIN_ZOOM, MAX_ZOOM);
      if (zoom === v.zoom) return;
      setViewport({
        zoom: zoom,
        x: px - ((px - v.x) / v.zoom) * zoom,
        y: py - ((py - v.y) / v.zoom) * zoom
      });
    }

    function setZoom(z) {
      var v = state.view;
      var r = el.getBoundingClientRect();
      var zoom = clamp(z, MIN_ZOOM, MAX_ZOOM);
      setViewport({
        zoom: zoom,
        x: r.width / 2 - (r.width / 2 - v.x) / v.zoom * zoom,
        y: r.height / 2 - (r.height / 2 - v.y) / v.zoom * zoom
      });
    }

    function centerOn(x, y) {
      var v = state.view;
      var r = el.getBoundingClientRect();
      setViewport({ zoom: v.zoom, x: r.width / 2 - x * v.zoom, y: r.height / 2 - y * v.zoom });
    }

    function focusNode(id) {
      var rect = rectOf(id);
      if (!rect) return;
      centerOn(rect.x + rect.w / 2, rect.y + rect.h / 2);
    }

    function visibleNodes() {
      var out = [];
      if (!state.map) return out;
      var root = state.map.nodes.find(function (n) { return n.id === state.map.rootId; }) || state.map.nodes[0];
      if (!root) return out;
      var walk = function (node) {
        out.push(node);
        if (node.collapsed) return;
        var kids = core && typeof core.childrenOf === "function" ? core.childrenOf(state.map, node.id) : childrenOf(state.map, node.id);
        kids.forEach(walk);
      };
      walk(root);
      return out;
    }

    function boundsOf(nodes) {
      if (!nodes.length) return null;
      var minX = Infinity, minY = Infinity, maxX = -Infinity, maxY = -Infinity;
      nodes.forEach(function (n) {
        var r = rectOf(n.id);
        if (!r) return;
        minX = Math.min(minX, r.x); minY = Math.min(minY, r.y);
        maxX = Math.max(maxX, r.x + r.w); maxY = Math.max(maxY, r.y + r.h);
      });
      if (minX === Infinity) return null;
      return { x: minX, y: minY, w: maxX - minX, h: maxY - minY };
    }

    function fit(maxZoom) {
      var nodes = visibleNodes();
      if (!nodes.length) return;
      var b = boundsOf(nodes);
      if (!b) return;
      var r = el.getBoundingClientRect();
      var pad = 64;
      // 普通编辑态最多放大到 120%，避免 1~2 个节点被放到过大；演示模式可传 2.0。
      var cap = typeof maxZoom === "number" && maxZoom > 0 ? maxZoom : 1.2;
      var zoom = clamp(
        Math.min((r.width - pad * 2) / Math.max(1, b.w), (r.height - pad * 2) / Math.max(1, b.h)),
        MIN_ZOOM, cap
      );
      setViewport({
        zoom: zoom,
        x: (r.width - b.w * zoom) / 2 - b.x * zoom,
        y: (r.height - b.h * zoom) / 2 - b.y * zoom
      });
    }

    // ---- 选择同步 -----------------------------------------------------------

    function currentSelection() {
      if (typeof host.getSelection === "function") {
        var sel = host.getSelection() || {};
        state.selection = {
          nodes: sel.nodes || [],
          edges: sel.edges || [],
          primary: sel.primary || (sel.nodes && sel.nodes[0]) || null
        };
      }
      return state.selection;
    }

    function commitSelection(sel) {
      state.selection = { nodes: sel.nodes || [], edges: sel.edges || [], primary: sel.primary || null };
      if (typeof host.setSelection === "function") {
        try { host.setSelection({ nodes: state.selection.nodes, edges: state.selection.edges, primary: state.selection.primary }); } catch (e) {}
      }
      renderSelectionOnly();
    }

    function clearSelection() {
      commitSelection({ nodes: [], edges: [], primary: null });
    }

    function isNodeSelected(id) { return state.selection.nodes.indexOf(id) >= 0; }
    function isEdgeSelected(id) { return state.selection.edges.indexOf(id) >= 0; }

    // ---- 布局 / 尺寸缓存 -----------------------------------------------------

    function computeLayout() {
      var map = state.map;
      state.rects = {};
      state.visible = {};
      if (!map) return;

      var positions = {};
      var layout = null;
      if (core && typeof core.layoutMap === "function") {
        try { layout = core.layoutMap(map); } catch (e) { layout = null; }
      }
      if (layout && layout.positions) positions = layout.positions;

      var s = settings();
      var nodes = map.nodes || [];
      for (var i = 0; i < nodes.length; i++) {
        var n = nodes[i];
        var size = sizeOf(n, s);
        var p = positions[n.id] || (n.position ? { x: n.position.x, y: n.position.y } : { x: 0, y: 0 });
        state.rects[n.id] = { x: p.x, y: p.y, w: size.w, h: size.h };
      }

      // 可见性：折叠后代隐藏
      var root = nodes.find(function (x) { return x.id === map.rootId; }) || nodes[0];
      if (root) {
        var walk = function (node) {
          state.visible[node.id] = true;
          if (node.collapsed) return;
          var kids = core && typeof core.childrenOf === "function" ? core.childrenOf(map, node.id) : childrenOf(map, node.id);
          kids.forEach(walk);
        };
        walk(root);
      }
    }

    // ---- 节点渲染 -----------------------------------------------------------

    function taskBadge(node) {
      if (!node.taskId || typeof host.getTasks !== "function") return null;
      var tasks = host.getTasks() || [];
      var t = tasks.find(function (x) { return x.id === node.taskId; });
      if (!t) return null;
      var label = t.status === "completed" ? "已完成" : t.status === "in_progress" ? "进行中" : "待认领";
      return { status: t.status, label: label };
    }

    function statusClass(status) {
      var map = { todo: "todo", doing: "doing", done: "done", blocked: "blocked" };
      return map[status] ? "mm-node--status-" + map[status] : "";
    }
    function priClass(pri) {
      var map = { low: "low", medium: "medium", high: "high", urgent: "urgent" };
      return map[pri] ? "mm-node--pri-" + map[pri] : "";
    }

    function ensureNodeEl(node) {
      var rect = state.rects[node.id];
      var el0 = nodeLayer.querySelector('[data-node-id="' + cssEscape(node.id) + '"]');
      if (!el0) {
        el0 = document.createElement("div");
        el0.className = "mm-node";
        el0.dataset.nodeId = node.id;
        // 内部结构
        var port = document.createElement("div");
        port.className = "mm-port mm-port--right";
        port.dataset.port = "right";
        el0.appendChild(port);

        var body = document.createElement("div");
        body.className = "mm-node-body";

        var topRow = document.createElement("div");
        topRow.className = "mm-node-top";
        var icon = document.createElement("span");
        icon.className = "mm-node-icon";
        var text = document.createElement("span");
        text.className = "mm-node-text";
        var badges = document.createElement("span");
        badges.className = "mm-node-badges";
        topRow.appendChild(icon); topRow.appendChild(text); topRow.appendChild(badges);

        var meta = document.createElement("div");
        meta.className = "mm-node-meta";

        var tags = document.createElement("div");
        tags.className = "mm-node-tags";

        var progress = document.createElement("div");
        progress.className = "mm-node-progress";
        var fill = document.createElement("div");
        fill.className = "mm-node-progress-fill";
        progress.appendChild(fill);

        body.appendChild(topRow); body.appendChild(meta); body.appendChild(tags); body.appendChild(progress);
        el0.appendChild(body);

        var collapse = document.createElement("button");
        collapse.type = "button";
        collapse.className = "mm-node-collapse";
        collapse.title = "折叠 / 展开";
        el0.appendChild(collapse);

        nodeLayer.appendChild(el0);
      }
      // 定位（transform，走合成层）
      el0.style.transform = "translate(" + rect.x + "px," + rect.y + "px)";
      el0.style.width = rect.w + "px";
      el0.style.height = rect.h + "px";

      // 属性 / class
      el0.dataset.type = node.parentId ? "child" : "root";
      el0.dataset.status = node.status || "none";
      el0.dataset.priority = node.priority || "none";
      el0.dataset.selected = isNodeSelected(node.id) ? "true" : "false";
      el0.dataset.collapsed = node.collapsed ? "true" : "false";
      el0.dataset.shape = node.shape || "rounded";
      el0.dataset.connecting = state.connectFrom === node.id ? "true" : "false";

      var cls = ["mm-node", "mm-node--" + (node.shape || "rounded")];
      var sc = statusClass(node.status); if (sc) cls.push(sc);
      var pc = priClass(node.priority); if (pc) cls.push(pc);
      if (isNodeSelected(node.id)) cls.push("mm-node--selected");
      if (node.collapsed) cls.push("mm-node--collapsed");
      if (state.highlight.ids.indexOf(node.id) >= 0) cls.push("mm-node--hit");
      if (state.highlight.dim && state.highlight.ids.length && state.highlight.ids.indexOf(node.id) < 0) cls.push("mm-node--dim");
      el0.className = cls.join(" ");

      if (node.color) el0.style.setProperty("--mm-node-color", node.color);
      else el0.style.removeProperty("--mm-node-color");
      if (node.textColor) el0.style.setProperty("--mm-node-text", node.textColor);
      else el0.style.removeProperty("--mm-node-text");

      // 文本 / 图标
      var iconEl = el0.querySelector(".mm-node-icon");
      iconEl.textContent = node.icon || "";
      var textEl = el0.querySelector(".mm-node-text");
      textEl.textContent = node.text || "";

      // 徽标：任务 / 优先级 / 状态
      var badgesEl = el0.querySelector(".mm-node-badges");
      badgesEl.textContent = "";
      var badge = taskBadge(node);
      if (badge) {
        var b = document.createElement("span");
        b.className = "mm-node-task mm-node-task--" + (badge.status || "pending");
        b.textContent = badge.label;
        badgesEl.appendChild(b);
      }
      if (node.priority && node.priority !== "none") {
        var p = document.createElement("span");
        p.className = "mm-node-pri mm-node-pri--" + node.priority;
        p.textContent = { low: "低", medium: "中", high: "高", urgent: "急" }[node.priority] || "!";
        p.title = "优先级：" + node.priority;
        badgesEl.appendChild(p);
      }
      if (node.status && node.status !== "none") {
        var st = document.createElement("span");
        st.className = "mm-node-status mm-node-status--" + node.status;
        st.title = "状态：" + node.status;
        badgesEl.appendChild(st);
      }

      // meta：备注 / 链接 / 负责人
      var metaEl = el0.querySelector(".mm-node-meta");
      metaEl.textContent = "";
      if (node.note) {
        var note = document.createElement("span");
        note.className = "mm-node-note-ico";
        note.title = "备注";
        note.textContent = "✎";
        metaEl.appendChild(note);
      }
      if (node.link) {
        var safeUrl = MM.core && typeof MM.core.safeLink === "function" ? MM.core.safeLink(node.link) : null;
        if (safeUrl) {
          var link = document.createElement("a");
          link.className = "mm-node-link-ico";
          link.title = safeUrl;
          link.textContent = "🔗";
          link.href = safeUrl;
          link.target = "_blank";
          link.rel = "noopener noreferrer";
          link.addEventListener("pointerdown", function (e) { e.stopPropagation(); });
          link.addEventListener("click", function (e) {
            e.preventDefault(); e.stopPropagation();
            if (typeof host.openLink === "function") host.openLink(safeUrl);
            else if (typeof window !== "undefined") window.open(safeUrl, "_blank", "noopener,noreferrer");
          });
          metaEl.appendChild(link);
        }
      }
      if (node.assignee) {
        var ass = document.createElement("span");
        ass.className = "mm-node-assignee";
        ass.textContent = "@" + node.assignee;
        metaEl.appendChild(ass);
      }
      if (!metaEl.children.length) metaEl.style.display = "none"; else metaEl.style.display = "";

      // 标签：最多 3 个 + 计数
      var tagsEl = el0.querySelector(".mm-node-tags");
      tagsEl.textContent = "";
      var tags = Array.isArray(node.tags) ? node.tags : [];
      var shown = tags.slice(0, 3);
      shown.forEach(function (t) {
        var chip = document.createElement("span");
        chip.className = "mm-node-tag";
        chip.textContent = t;
        tagsEl.appendChild(chip);
      });
      if (tags.length > 3) {
        var more = document.createElement("span");
        more.className = "mm-node-tag mm-node-tag--more";
        more.textContent = "+" + (tags.length - 3);
        tagsEl.appendChild(more);
      }
      tagsEl.style.display = tags.length ? "" : "none";

      // 进度条
      var progEl = el0.querySelector(".mm-node-progress");
      var prog = typeof node.progress === "number" ? clamp(node.progress, 0, 100) : 0;
      progEl.style.display = prog > 0 ? "" : "none";
      el0.querySelector(".mm-node-progress-fill").style.width = prog + "%";

      // 折叠按钮 + 计数
      var kids = core && typeof core.childrenOf === "function" ? core.childrenOf(state.map, node.id) : childrenOf(state.map, node.id);
      var collapseBtn = el0.querySelector(".mm-node-collapse");
      if (kids.length) {
        collapseBtn.style.display = "";
        collapseBtn.textContent = node.collapsed ? "› " + kids.length : "⌄ " + kids.length;
      } else {
        collapseBtn.style.display = "none";
      }
      return el0;
    }

    function cssEscape(s) {
      if (window.CSS && typeof window.CSS.escape === "function") return window.CSS.escape(s);
      return String(s).replace(/[^a-zA-Z0-9_-]/g, "\\$&");
    }

    function renderNodes() {
      var map = state.map;
      if (!map) { nodeLayer.textContent = ""; return; }
      var seen = {};
      map.nodes.forEach(function (n) {
        if (!state.visible[n.id]) return;
        ensureNodeEl(n);
        seen[n.id] = true;
      });
      // 移除已不存在 / 隐藏的节点
      var old = nodeLayer.querySelectorAll("[data-node-id]");
      for (var i = 0; i < old.length; i++) {
        var id = old[i].dataset.nodeId;
        if (!seen[id]) old[i].parentNode.removeChild(old[i]);
      }
    }

    // ---- 连线渲染 -----------------------------------------------------------

    function treeEdges() {
      var map = state.map;
      if (!map) return [];
      var out = [];
      map.nodes.forEach(function (n) {
        if (!n.parentId || !state.visible[n.id] || !state.visible[n.parentId]) return;
        out.push({ id: "tree:" + n.id, source: n.parentId, target: n.id, kind: "tree", style: "solid", label: "", color: null, arrowStart: false, arrowEnd: false, tree: true });
      });
      return out;
    }

    function edgeStroke(edge) {
      if (edge.tree) return "var(--line)";
      return edge.color || "var(--accent)";
    }

    function buildEdgeGroup(edge) {
      var a = rectOf(edge.source);
      var b = rectOf(edge.target);
      if (!a || !b) return null;
      var layout = state.map.layout || "right";
      var conn = settings().connection;
      var path = core && typeof core.connectionPath === "function"
        ? core.connectionPath(a, b, conn, layout)
        : edgePathBetween(a, b, layout, conn);

      var g = document.createElementNS(SVG_NS, "g");
      g.setAttribute("class", "mm-edge" + (edge.tree ? " mm-edge--tree" : " mm-edge--rel"));
      g.dataset.edgeId = edge.id;
      g.dataset.kind = edge.kind || "relation";
      g.dataset.selected = isEdgeSelected(edge.id) ? "true" : "false";

      var hit = document.createElementNS(SVG_NS, "path");
      hit.setAttribute("class", "mm-edge-hit");
      hit.setAttribute("d", path.d);
      hit.setAttribute("fill", "none");
      g.appendChild(hit);

      var main = document.createElementNS(SVG_NS, "path");
      main.setAttribute("class", "mm-edge-line");
      main.setAttribute("d", path.d);
      main.setAttribute("fill", "none");
      main.setAttribute("stroke", edgeStroke(edge));
      main.setAttribute("stroke-width", isEdgeSelected(edge.id) ? 2.5 : 1.5);
      if (edge.style === "dashed") main.setAttribute("stroke-dasharray", "6 4");
      else if (edge.style === "dotted") main.setAttribute("stroke-dasharray", "2 4");
      if (edge.arrowEnd) main.setAttribute("marker-end", edge.tree ? "url(#mm-arrow)" : "url(#mm-arrow)");
      if (edge.arrowStart) main.setAttribute("marker-start", "url(#mm-arrow)");
      g.appendChild(main);

      if (edge.label) {
        var label = document.createElementNS(SVG_NS, "text");
        label.setAttribute("class", "mm-edge-label");
        label.setAttribute("x", path.labelX);
        label.setAttribute("y", path.labelY);
        label.textContent = edge.label;
        g.appendChild(label);
      }
      return g;
    }

    function renderEdges() {
      // 清空（保留 defs）
      var defs = svg.querySelector("defs");
      svg.textContent = "";
      if (defs) svg.appendChild(defs);
      if (!state.map) return;

      var edges = treeEdges();
      (state.map.edges || []).forEach(function (e) {
        if (!state.visible[e.source] || !state.visible[e.target]) return;
        edges.push(e);
      });

      edges.forEach(function (edge) {
        var g = buildEdgeGroup(edge);
        if (g) svg.appendChild(g);
      });
    }

    function renderSelectionOnly() {
      nodeLayer.querySelectorAll("[data-node-id]").forEach(function (el0) {
        var id = el0.dataset.nodeId;
        var sel = isNodeSelected(id);
        el0.dataset.selected = sel ? "true" : "false";
        el0.classList.toggle("mm-node--selected", sel);
      });
      svg.querySelectorAll("[data-edge-id]").forEach(function (g) {
        var sel = isEdgeSelected(g.dataset.edgeId);
        g.dataset.selected = sel ? "true" : "false";
      });
      renderBreadcrumb();
    }

    function renderBreadcrumb() {
      var primary = state.selection.primary;
      if (!primary || !nodeById(primary)) { breadcrumb.textContent = ""; return; }
      var path = core && typeof core.pathOf === "function" ? core.pathOf(state.map, primary) : null;
      var names = [];
      if (path && path.length) {
        path.forEach(function (id) { var n = nodeById(id); if (n) names.push(n.text || n.id); });
      } else {
        var n = nodeById(primary); if (n) names.push(n.text || n.id);
      }
      breadcrumb.textContent = names.join(" / ");
    }

    function renderMinimap() {
      if (!minimap || !settings().showMinimap) { minimap.style.display = "none"; return; }
      minimap.style.display = "";
      var existing = minimap.querySelector("svg");
      if (existing) minimap.removeChild(existing);
      var mw = 160, mh = 110;
      var b = boundsOf(visibleNodes());
      if (!b) { return; }
      var scale = Math.min(mw / Math.max(1, b.w), mh / Math.max(1, b.h));
      var g = document.createElementNS(SVG_NS, "svg");
      g.setAttribute("width", mw); g.setAttribute("height", mh);
      g.setAttribute("class", "mm-minimap-svg");
      var ox = (mw - b.w * scale) / 2, oy = (mh - b.h * scale) / 2;
      state.map.nodes.forEach(function (n) {
        var r = rectOf(n.id); if (!r || !state.visible[n.id]) return;
        var rect = document.createElementNS(SVG_NS, "rect");
        rect.setAttribute("x", ox + (r.x - b.x) * scale);
        rect.setAttribute("y", oy + (r.y - b.y) * scale);
        rect.setAttribute("width", Math.max(2, r.w * scale));
        rect.setAttribute("height", Math.max(2, r.h * scale));
        rect.setAttribute("class", "mm-minimap-node" + (isNodeSelected(n.id) ? " mm-minimap-node--sel" : ""));
        g.appendChild(rect);
      });
      // 视口框
      var v = state.view;
      var vrect = document.createElementNS(SVG_NS, "rect");
      vrect.setAttribute("x", ox + (-v.x / v.zoom - b.x) * scale);
      vrect.setAttribute("y", oy + (-v.y / v.zoom - b.y) * scale);
      vrect.setAttribute("width", (el.clientWidth / v.zoom) * scale);
      vrect.setAttribute("height", (el.clientHeight / v.zoom) * scale);
      vrect.setAttribute("class", "mm-minimap-view");
      g.appendChild(vrect);
      minimap.appendChild(g);
    }

    function renderHint() {
      if (!state.map || !state.map.nodes || !state.map.nodes.length) {
        hint.style.display = "";
        hint.textContent = (host.lang === "en") ? "Empty map — double-click or press Tab to add a node." : "空白导图 · 双击节点或按 Tab 添加子节点";
      } else {
        hint.style.display = "none";
      }
    }

    function render() {
      currentSelection();
      computeLayout();
      renderNodes();
      renderEdges();
      renderBreadcrumb();
      renderMinimap();
      renderHint();
      applyViewportDom();
    }

    // ---- 对外方法 -----------------------------------------------------------

    function setData(map, view) {
      state.map = map;
      state.connectFrom = null;
      if (view) setViewport({ x: view.x, y: view.y, zoom: view.zoom });
      else if (typeof host.getView === "function") {
        var v = host.getView();
        if (v) state.view = { x: v.x, y: v.y, zoom: clamp(v.zoom || 1, MIN_ZOOM, MAX_ZOOM) };
      }
      render();
    }

    function getNodeEl(id) {
      return nodeLayer.querySelector('[data-node-id="' + cssEscape(id) + '"]');
    }

    function getSelectionRect() {
      var ids = state.selection.nodes.filter(function (id) { return rectOf(id); });
      if (!ids.length) return null;
      var minX = Infinity, minY = Infinity, maxX = -Infinity, maxY = -Infinity;
      ids.forEach(function (id) {
        var r = rectOf(id);
        minX = Math.min(minX, r.x); minY = Math.min(minY, r.y);
        maxX = Math.max(maxX, r.x + r.w); maxY = Math.max(maxY, r.y + r.h);
      });
      return { x: minX, y: minY, w: maxX - minX, h: maxY - minY };
    }

    function flashNodes(ids) {
      (ids || []).forEach(function (id) {
        var el0 = getNodeEl(id);
        if (!el0) return;
        el0.classList.add("mm-node--flash");
        var timer = setTimeout(function () {
          el0.classList.remove("mm-node--flash");
        }, FLASH_MS);
        state.flashTimers.push(timer);
      });
    }

    function setHighlight(h) {
      h = h || {};
      state.highlight = { ids: h.ids || [], dim: h.dim === true, query: h.query || "" };
      renderNodes();
    }

    function setPresentation(on) {
      state.presenting = !!on;
      el.classList.toggle("mm-canvas--present", state.presenting);
    }

    function startConnect(nodeId) {
      state.connectFrom = nodeId;
      renderSelectionOnly();
    }

    // ---- 拖拽：平移 / 框选 / 节点 / 连线 -------------------------------------

    function onPointerDown(e) {
      if (e.button !== 0 && e.button !== 1) return;
      var target = e.target;
      var nodeEl = target.closest ? target.closest("[data-node-id]") : null;
      var edgeEl = target.closest ? target.closest("[data-edge-id]") : null;
      var portEl = target.closest ? target.closest(".mm-port") : null;
      var collapseEl = target.closest ? target.closest(".mm-node-collapse") : null;

      if (collapseEl) {
        e.stopPropagation();
        var cNode = collapseEl.closest("[data-node-id]");
        if (cNode) toggleCollapse(cNode.dataset.nodeId);
        return;
      }

      if (portEl) {
        e.stopPropagation();
        var pNode = portEl.closest("[data-node-id]");
        beginConnectDrag(e, pNode.dataset.nodeId);
        return;
      }

      if (edgeEl) {
        e.stopPropagation();
        var edgeId = edgeEl.dataset.edgeId;
        commitSelection({ nodes: [], edges: [edgeId], primary: null });
        return;
      }

      if (nodeEl) {
        onNodePointerDown(e, nodeEl.dataset.nodeId);
        return;
      }

      // 空白：平移或框选
      if (state.connectFrom) { state.connectFrom = null; renderSelectionOnly(); }
      el.setPointerCapture(e.pointerId);

      if (state.spaceDown || e.button === 1 || !state.map) {
        interaction = {
          kind: "pan", pointerId: e.pointerId,
          startX: e.clientX, startY: e.clientY,
          originX: state.view.x, originY: state.view.y, moved: false
        };
      } else {
        interaction = {
          kind: "marquee", pointerId: e.pointerId,
          startX: e.clientX, startY: e.clientY,
          worldStart: toWorld(e.clientX, e.clientY), moved: false
        };
      }
    }

    function onNodePointerDown(e, nodeId) {
      var node = nodeById(nodeId);
      if (!node) return;

      // 点选连线模式：第二个节点成边
      if (state.connectFrom && state.connectFrom !== nodeId) {
        var source = state.connectFrom;
        state.connectFrom = null;
        createEdge(source, nodeId);
        return;
      }

      // 选择逻辑
      var sel = currentSelection();
      var additive = e.ctrlKey || e.metaKey || e.shiftKey;
      if (additive) {
        var nodes = sel.nodes.slice();
        var idx = nodes.indexOf(nodeId);
        if (idx >= 0) nodes.splice(idx, 1); else nodes.push(nodeId);
        commitSelection({ nodes: nodes, edges: [], primary: nodeId });
      } else if (!isNodeSelected(nodeId)) {
        commitSelection({ nodes: [nodeId], edges: [], primary: nodeId });
      }

      el.setPointerCapture(e.pointerId);

      var selectedIds = state.selection.nodes.slice();
      var origins = {};
      selectedIds.forEach(function (id) {
        var r = rectOf(id);
        origins[id] = { x: r ? r.x : 0, y: r ? r.y : 0 };
      });

      // 与选中节点相连的边（拖拽期间进 ghost 层）
      var edgeEls = [];
      if (state.map) {
        (state.map.edges || []).forEach(function (edge) {
          if (selectedIds.indexOf(edge.source) >= 0 || selectedIds.indexOf(edge.target) >= 0) {
            var g = svg.querySelector('[data-edge-id="' + cssEscape(edge.id) + '"]');
            if (g) edgeEls.push({ edge: edge, el: g });
          }
        });
      }

      interaction = {
        kind: "node",
        pointerId: e.pointerId,
        nodeId: nodeId,
        selectedIds: selectedIds,
        origins: origins,
        startX: e.clientX, startY: e.clientY,
        zoom: state.view.zoom,
        moved: false,
        edgeEls: edgeEls,
        ghostPaths: [],
        lastX: origins[nodeId].x, lastY: origins[nodeId].y,
        dropTarget: null, dropZone: null,
        alt: e.altKey
      };
    }

    function beginConnectDrag(e, sourceId) {
      el.setPointerCapture(e.pointerId);
      interaction = {
        kind: "connect", pointerId: e.pointerId,
        source: sourceId, moved: false,
        preview: null
      };
    }

    function toggleCollapse(nodeId) {
      var node = nodeById(nodeId);
      if (!node) return;
      applyOps([{ op: "update_node", node_id: nodeId, collapsed: !node.collapsed }], { label: node.collapsed ? "展开节点" : "折叠节点" });
    }

    function createEdge(source, target) {
      if (source === target) return;
      var dup = (state.map.edges || []).some(function (x) {
        return (x.source === source && x.target === target) || (x.source === target && x.target === source);
      });
      if (dup) { toast("两节点间已存在连线"); return; }
      applyOps([{
        op: "add_edge", source: source, target: target,
        label: "", kind: "relation", style: "solid",
        arrow_start: false, arrow_end: true
      }], { label: "创建关系连线" });
    }

    function onPointerMove(e) {
      var drag = interaction;
      if (!drag || drag.pointerId !== e.pointerId) return;
      var dx = e.clientX - drag.startX;
      var dy = e.clientY - drag.startY;
      if (!drag.moved && Math.abs(dx) + Math.abs(dy) < 3) return;
      drag.moved = true;

      if (drag.kind === "pan") {
        state.view.x = drag.originX + dx;
        state.view.y = drag.originY + dy;
        applyViewportDom();
        return;
      }

      if (drag.kind === "marquee") {
        if (!state.map) return;
        var cur = toWorld(e.clientX, e.clientY);
        var x1 = Math.min(drag.worldStart.x, cur.x), y1 = Math.min(drag.worldStart.y, cur.y);
        var x2 = Math.max(drag.worldStart.x, cur.x), y2 = Math.max(drag.worldStart.y, cur.y);
        marquee.style.display = "";
        marquee.style.left = state.view.x + x1 * state.view.zoom + "px";
        marquee.style.top = state.view.y + y1 * state.view.zoom + "px";
        marquee.style.width = (x2 - x1) * state.view.zoom + "px";
        marquee.style.height = (y2 - y1) * state.view.zoom + "px";

        var hit = [];
        state.map.nodes.forEach(function (n) {
          var r = rectOf(n.id); if (!r || !state.visible[n.id]) return;
          if (r.x < x2 && r.x + r.w > x1 && r.y < y2 && r.y + r.h > y1) hit.push(n.id);
        });
        commitSelection({ nodes: hit, edges: [], primary: hit[0] || null });
        return;
      }

      if (drag.kind === "connect") {
        var wp = toWorld(e.clientX, e.clientY);
        var a = rectOf(drag.source);
        if (!a) return;
        var path = edgePathBetween(a, { x: wp.x - 4, y: wp.y - 10, w: 8, h: 20 }, state.map.layout || "right", settings().connection);
        if (!drag.preview) {
          var p = document.createElementNS(SVG_NS, "path");
          p.setAttribute("class", "mm-connect-preview");
          ghostG.appendChild(p);
          drag.preview = p;
        }
        drag.preview.setAttribute("d", path.d);
        return;
      }

      // node 拖拽
      var free = e.altKey || settings().autoLayout === false;
      var z = drag.zoom;
      var newPos = {};
      drag.selectedIds.forEach(function (id) {
        var ox = drag.origins[id].x, oy = drag.origins[id].y;
        var nx = ox + dx / z, ny = oy + dy / z;
        if (settings().snap) { nx = Math.round(nx / SNAP) * SNAP; ny = Math.round(ny / SNAP) * SNAP; }
        newPos[id] = { x: nx, y: ny };
      });
      drag.lastX = newPos[drag.nodeId].x;
      drag.lastY = newPos[drag.nodeId].y;

      // 直接改 DOM
      drag.selectedIds.forEach(function (id) {
        var el0 = getNodeEl(id);
        if (el0) el0.style.transform = "translate(" + newPos[id].x + "px," + newPos[id].y + "px)";
      });

      // ghost 层边跟随
      drag.edgeEls.forEach(function (item, i) {
        if (!drag.ghostPaths[i]) {
          var gp = document.createElementNS(SVG_NS, "path");
          gp.setAttribute("class", "mm-ghost-edge");
          ghostG.appendChild(gp);
          drag.ghostPaths[i] = gp;
          if (item.el) item.el.style.visibility = "hidden";
        }
        var from = item.edge.source === drag.nodeId ? newPos[item.edge.source] : rectOf(item.edge.source);
        var to = item.edge.target === drag.nodeId ? newPos[item.edge.target] : rectOf(item.edge.target);
        if (from && to) {
          var rr = edgePathBetween(
            { x: from.x, y: from.y, w: (rectOf(item.edge.source) || {}).w || 120, h: (rectOf(item.edge.source) || {}).h || 60 },
            { x: to.x, y: to.y, w: (rectOf(item.edge.target) || {}).w || 120, h: (rectOf(item.edge.target) || {}).h || 60 },
            state.map.layout || "right", settings().connection
          );
          drag.ghostPaths[i].setAttribute("d", rr.d);
        }
      });

      // 落点检测（非自由模式）
      drag.dropTarget = null; drag.dropZone = null;
      if (!free) {
        var hoverEl = document.elementFromPoint(e.clientX, e.clientY);
        var hovNode = hoverEl && hoverEl.closest ? hoverEl.closest("[data-node-id]") : null;
        if (hovNode) {
          var tid = hovNode.dataset.nodeId;
          if (tid !== drag.nodeId && canMove(drag.nodeId, tid)) {
            var tr = rectOf(tid);
            var rel = (e.clientY - el.getBoundingClientRect().top - state.view.y) / state.view.zoom - tr.y;
            drag.dropTarget = tid;
            drag.dropZone = rel < tr.h / 3 ? "before" : rel > tr.h * 2 / 3 ? "after" : "child";
          }
        }
      }
      // 高亮落点
      nodeLayer.querySelectorAll(".mm-node--drop").forEach(function (n) { n.classList.remove("mm-node--drop"); });
      if (drag.dropTarget) {
        var tEl = getNodeEl(drag.dropTarget);
        if (tEl) tEl.classList.add("mm-node--drop");
      }
    }

    function canMove(nodeId, newParentId) {
      if (core && typeof core.canMoveTo === "function") {
        try { return core.canMoveTo(state.map, nodeId, newParentId); } catch (e) { return false; }
      }
      // 本地兜底：不能挂到自己或后代
      if (nodeId === newParentId) return false;
      var desc = core && typeof core.descendantsOf === "function" ? core.descendantsOf(state.map, nodeId) : [];
      return desc.indexOf(newParentId) < 0;
    }

    function onPointerUp(e) {
      var drag = interaction;
      if (!drag || drag.pointerId !== e.pointerId) return;
      interaction = null;
      if (el.hasPointerCapture && el.hasPointerCapture(e.pointerId)) el.releasePointerCapture(e.pointerId);

      if (drag.kind === "marquee") {
        marquee.style.display = "none";
        return;
      }

      if (drag.kind === "connect") {
        if (drag.preview) ghostG.removeChild(drag.preview);
        if (!drag.moved) {
          // 单击 port：进入点选连线模式，再点目标节点成边
          state.connectFrom = drag.source;
          renderSelectionOnly();
          return;
        }
        var hoverEl = document.elementFromPoint(e.clientX, e.clientY);
        var hovNode = hoverEl && hoverEl.closest ? hoverEl.closest("[data-node-id]") : null;
        if (hovNode && hovNode.dataset.nodeId !== drag.source) {
          createEdge(drag.source, hovNode.dataset.nodeId);
        }
        return;
      }

      if (drag.kind !== "node") return;

      // 恢复真实边、清 ghost
      drag.edgeEls.forEach(function (item) { if (item.el) item.el.style.visibility = ""; });
      drag.ghostPaths.forEach(function (p) { if (p.parentNode) p.parentNode.removeChild(p); });
      nodeLayer.querySelectorAll(".mm-node--drop").forEach(function (n) { n.classList.remove("mm-node--drop"); });

      if (!drag.moved) return;

      var free = e.altKey || settings().autoLayout === false;

      if (drag.dropTarget && canMove(drag.nodeId, drag.dropTarget)) {
        // 重挂载 / 同级重排
        if (drag.dropZone === "child") {
          applyOps([{ op: "move_node", node_id: drag.nodeId, new_parent_id: drag.dropTarget }], { label: "移动节点" });
        } else {
          var target = nodeById(drag.dropTarget);
          var idx = siblingIndex(drag.dropTarget);
          var newParent = target.parentId;
          var newIndex = drag.dropZone === "after" ? idx + 1 : idx;
          applyOps([{ op: "move_node", node_id: drag.nodeId, new_parent_id: newParent, index: newIndex }], { label: "重排节点" });
        }
        return;
      }

      if (free) {
        // 重新读松手位置（DOM 上的最终值）
        var positions = readDragPositions(drag);
        var ops = drag.selectedIds.map(function (id) {
          return { op: "set_position", node_id: id, x: Math.round(positions[id].x), y: Math.round(positions[id].y) };
        });
        if (settings().autoLayout === true) {
          ops.push({ op: "update_map", settings: { autoLayout: false, connection: settings().connection, grid: settings().grid, snap: settings().snap, showMinimap: settings().showMinimap, nodeWidth: settings().nodeWidth } });
        }
        applyOps(ops, { label: "移动节点" });
        return;
      }

      // 非法落点：恢复布局位置
      render();
    }

    function readDragPositions(drag) {
      var out = {};
      drag.selectedIds.forEach(function (id) {
        var el0 = getNodeEl(id);
        if (el0) {
          var m = /translate\((-?[\d.]+)px,(-?[\d.]+)px\)/.exec(el0.style.transform || "");
          out[id] = m ? { x: parseFloat(m[1]), y: parseFloat(m[2]) } : drag.origins[id];
        } else {
          out[id] = drag.origins[id];
        }
      });
      return out;
    }

    function siblingIndex(id) {
      var node = nodeById(id);
      if (!node) return 0;
      var kids = core && typeof core.childrenOf === "function" ? core.childrenOf(state.map, node.parentId) : childrenOf(state.map, node.parentId);
      return Math.max(0, kids.findIndex(function (n) { return n.id === id; }));
    }

    // ---- 内联编辑 -----------------------------------------------------------

    function beginEdit(nodeId) {
      if (state.editing) cancelEdit(true);
      var node = nodeById(nodeId);
      var el0 = getNodeEl(nodeId);
      if (!node || !el0) return;

      var textarea = document.createElement("textarea");
      textarea.className = "mm-node-editor";
      textarea.value = node.text || "";
      textarea.rows = 1;
      var body = el0.querySelector(".mm-node-body");
      body.appendChild(textarea);
      textarea.style.height = "auto";
      textarea.style.height = textarea.scrollHeight + "px";
      textarea.focus();
      textarea.select();

      state.editing = { nodeId: nodeId, textarea: textarea, cancelled: false };

      textarea.addEventListener("keydown", function (e) {
        e.stopPropagation();
        if (e.key === "Escape") { e.preventDefault(); state.editing.cancelled = true; textarea.blur(); return; }
        if (e.key === "Enter" && (e.ctrlKey || e.metaKey)) {
          e.preventDefault(); commitEdit(); addSiblingAfter(nodeId); return;
        }
        if (e.key === "Enter") {
          e.preventDefault(); commitEdit(); return;
        }
        if (e.key === "Tab") {
          e.preventDefault(); commitEdit(); addChildOf(nodeId); return;
        }
      });
      textarea.addEventListener("blur", function () { commitEdit(); });
    }

    function commitEdit() {
      var ed = state.editing;
      if (!ed) return;
      var node = nodeById(ed.nodeId);
      var val = ed.textarea.value.trim();
      if (!ed.cancelled && node && val && val !== (node.text || "")) {
        applyOps([{ op: "update_node", node_id: ed.nodeId, text: val }], { label: "编辑节点" });
      }
      // 先从 DOM 移除编辑框：render() 复用已有节点 DOM（ensureNodeEl 按 data-node-id 查找），
      // 不主动移除会让 textarea 永远留在节点里，和更新后的文本叠在一起。
      // 必须先清 state.editing：removeChild 会同步触发 blur → commitEdit，重入时直接返回。
      state.editing = null;
      if (ed.textarea && ed.textarea.parentNode) ed.textarea.parentNode.removeChild(ed.textarea);
      if (typeof host.editNodeEnded === "function") { try { host.editNodeEnded(ed.nodeId); } catch (e) {} }
      render();
    }

    function cancelEdit(silent) {
      var ed = state.editing;
      if (!ed) return;
      ed.cancelled = true;
      // 必须先清 state.editing：removeChild 会同步触发 blur → commitEdit，重入时直接返回，
      // 否则 commitEdit 先移除了 textarea，这里的 removeChild 会抛 NotFoundError。
      state.editing = null;
      if (ed.textarea && ed.textarea.parentNode) ed.textarea.parentNode.removeChild(ed.textarea);
      if (!silent) render();
    }

    function addChildOf(parentId) {
      if (typeof host.addChild === "function") { host.addChild(parentId); return; }
      applyOps([{ op: "add_node", parent_id: parentId, text: "新节点" }], { label: "添加子节点" });
    }

    function addSiblingAfter(nodeId) {
      var node = nodeById(nodeId);
      if (!node) return;
      if (typeof host.addSibling === "function") { host.addSibling(nodeId); return; }
      var idx = siblingIndex(nodeId) + 1;
      applyOps([{ op: "add_node", parent_id: node.parentId || state.map.rootId, index: idx, text: "新节点" }], { label: "添加同级节点" });
    }

    // ---- 快捷键 -------------------------------------------------------------

    function isEditableTarget(t) {
      return t && (t.tagName === "TEXTAREA" || t.tagName === "INPUT" || t.tagName === "SELECT" || t.isContentEditable);
    }

    function onKeyDown(e) {
      if (state.editing) return; // 编辑框自己处理
      var t = e.target;
      if (isEditableTarget(t)) return;

      var mod = e.ctrlKey || e.metaKey;

      if (e.key === " ") { state.spaceDown = true; e.preventDefault(); return; }

      switch (e.key) {
        case "Tab":
          e.preventDefault();
          if (state.selection.primary) addChildOf(state.selection.primary);
          else if (state.map && state.map.rootId) addChildOf(state.map.rootId);
          return;
        case "Enter":
          e.preventDefault();
          if (state.selection.primary) addSiblingAfter(state.selection.primary);
          return;
        case "Delete":
        case "Backspace":
          e.preventDefault();
          deleteSelection();
          return;
        case "F2":
          e.preventDefault();
          if (state.selection.primary) beginEdit(state.selection.primary);
          return;
        case "Escape":
          if (state.connectFrom) { state.connectFrom = null; renderSelectionOnly(); }
          else if (state.selection.nodes.length || state.selection.edges.length) clearSelection();
          else if (state.presenting && typeof host.exitPresentation === "function") host.exitPresentation();
          return;
        case "+": case "=": zoomBy(1.2); return;
        case "-": case "_": zoomBy(1 / 1.2); return;
        case "0": if (!mod) fit(); return;
        case "1": if (!mod) setZoom(1); return;
        case "?": if (typeof host.toggleShortcuts === "function") host.toggleShortcuts(); return;
      }

      if (mod) {
        switch (e.key.toLowerCase()) {
          case "z":
            e.preventDefault();
            if (e.shiftKey) { if (typeof host.redo === "function") host.redo(); }
            else { if (typeof host.undo === "function") host.undo(); }
            return;
          case "y": e.preventDefault(); if (typeof host.redo === "function") host.redo(); return;
          case "c": if (typeof host.copySelection === "function") host.copySelection(); return;
          case "v": if (typeof host.pasteClipboard === "function") host.pasteClipboard(); return;
          case "d": e.preventDefault(); if (typeof host.duplicateSelection === "function") host.duplicateSelection(); return;
          case "a":
            e.preventDefault();
            var all = visibleNodes().map(function (n) { return n.id; });
            commitSelection({ nodes: all, edges: [], primary: all[0] || null });
            return;
          case "f": e.preventDefault(); if (typeof host.focusSearch === "function") host.focusSearch(); return;
        }
        return;
      }

      // 方向键：在相邻节点间移动选择
      if (e.key.indexOf("Arrow") === 0) {
        e.preventDefault();
        navigate(e.key);
      }
    }

    function onKeyUp(e) {
      if (e.key === " ") state.spaceDown = false;
    }

    function navigate(key) {
      var cur = state.selection.primary;
      var nodes = visibleNodes();
      if (!nodes.length) return;
      if (!cur) { commitSelection({ nodes: [nodes[0].id], edges: [], primary: nodes[0].id }); return; }
      var cr = rectOf(cur);
      if (!cr) return;
      var cc = { x: cr.x + cr.w / 2, y: cr.y + cr.h / 2 };
      var best = null, bestScore = Infinity;
      nodes.forEach(function (n) {
        if (n.id === cur) return;
        var r = rectOf(n.id); if (!r) return;
        var nc = { x: r.x + r.w / 2, y: r.y + r.h / 2 };
        var ok = false;
        if (key === "ArrowRight" && nc.x > cc.x) ok = true;
        if (key === "ArrowLeft" && nc.x < cc.x) ok = true;
        if (key === "ArrowDown" && nc.y > cc.y) ok = true;
        if (key === "ArrowUp" && nc.y < cc.y) ok = true;
        if (!ok) return;
        var score = Math.abs(nc.x - cc.x) + Math.abs(nc.y - cc.y);
        if (score < bestScore) { bestScore = score; best = n.id; }
      });
      if (best) {
        commitSelection({ nodes: [best], edges: [], primary: best });
        focusNode(best);
      }
    }

    function deleteSelection() {
      var sel = state.selection;
      if (typeof host.deleteSelection === "function") { host.deleteSelection(); return; }
      var ops = [];
      sel.nodes.forEach(function (id) { ops.push({ op: "delete_node", node_id: id, cascade: true }); });
      sel.edges.forEach(function (id) { ops.push({ op: "delete_edge", edge_id: id }); });
      if (ops.length) applyOps(ops, { label: "删除选中" });
    }

    function applyOps(ops, opts) {
      if (typeof host.applyOps === "function") {
        try { host.applyOps(ops, opts); } catch (e) { toast(e && e.message ? e.message : String(e)); }
      } else {
        toast("当前环境不支持提交操作");
      }
    }

    // ---- 事件绑定 -----------------------------------------------------------

    on(el, "pointerdown", onPointerDown);
    on(el, "pointermove", onPointerMove);
    on(el, "pointerup", onPointerUp);
    on(el, "pointercancel", onPointerUp);
    on(el, "keydown", onKeyDown);
    on(el, "keyup", onKeyUp);
    on(el, "wheel", function (e) {
      e.preventDefault();
      var r = el.getBoundingClientRect();
      zoomBy(Math.exp(-e.deltaY * 0.0015), { x: e.clientX - r.left, y: e.clientY - r.top });
    }, { passive: false });
    on(el, "dblclick", function (e) {
      var nodeEl = e.target.closest ? e.target.closest("[data-node-id]") : null;
      if (nodeEl) { e.preventDefault(); beginEdit(nodeEl.dataset.nodeId); return; }
      var edgeEl = e.target.closest ? e.target.closest("[data-edge-id]") : null;
      if (edgeEl && typeof host.openContextMenu === "function") {
        host.openContextMenu("edge", { edgeId: edgeEl.dataset.edgeId }, e.clientX, e.clientY);
      }
    });
    on(el, "contextmenu", function (e) {
      var nodeEl = e.target.closest ? e.target.closest("[data-node-id]") : null;
      var edgeEl = e.target.closest ? e.target.closest("[data-edge-id]") : null;
      if (nodeEl) {
        e.preventDefault();
        if (typeof host.openContextMenu === "function") host.openContextMenu("node", { nodeId: nodeEl.dataset.nodeId }, e.clientX, e.clientY);
      } else if (edgeEl) {
        e.preventDefault();
        if (typeof host.openContextMenu === "function") host.openContextMenu("edge", { edgeId: edgeEl.dataset.edgeId }, e.clientX, e.clientY);
      }
    });

    // 缩放控件
    function ctlBtn(label, title, fn) {
      var b = document.createElement("button");
      b.type = "button";
      b.className = "mm-zoom-btn";
      b.textContent = label;
      b.title = title;
      b.addEventListener("click", function (e) { e.stopPropagation(); fn(); });
      zoomCtl.appendChild(b);
      return b;
    }
    ctlBtn("−", "缩小", function () { zoomBy(1 / 1.2); });
    var pct = document.createElement("span");
    pct.className = "mm-zoom-pct";
    pct.textContent = "100%";
    zoomCtl.appendChild(pct);
    ctlBtn("+", "放大", function () { zoomBy(1.2); });
    ctlBtn("⛶", "适应画布", fit);
    ctlBtn("100%", "100%", function () { setZoom(1); });
    ctlBtn("◎", "聚焦选中", function () {
      if (state.selection.primary) focusNode(state.selection.primary);
      else fit();
    });

    // 小地图点击定位
    minimap.addEventListener("pointerdown", function (e) {
      var g = minimap.querySelector("svg");
      if (!g) return;
      var r = g.getBoundingClientRect();
      var b = boundsOf(visibleNodes());
      if (!b) return;
      var scale = Math.min(160 / Math.max(1, b.w), 110 / Math.max(1, b.h));
      var ox = (160 - b.w * scale) / 2, oy = (110 - b.h * scale) / 2;
      var wx = b.x + ((e.clientX - r.left - ox) / scale);
      var wy = b.y + ((e.clientY - r.top - oy) / scale);
      centerOn(wx, wy);
    });

    function onResize() { applyViewportDom(); renderMinimap(); }
    on(window, "resize", onResize);

    // ---- 导出 SVG -----------------------------------------------------------

    function exportSvg() {
      var nodes = visibleNodes();
      var b = boundsOf(nodes) || { x: 0, y: 0, w: 400, h: 300 };
      var pad = 40;
      var vb = { x: b.x - pad, y: b.y - pad, w: b.w + pad * 2, h: b.h + pad * 2 };
      var theme = (state.map && state.map.theme) || {};      var bgFill = theme.background || "#faf9f5";
      var fg = theme.textColor || "#141413";
      var line = theme.lineColor || "#8a8880";

      var parts = [];
      parts.push('<svg xmlns="http://www.w3.org/2000/svg" viewBox="' + vb.x + " " + vb.y + " " + vb.w + " " + vb.h + '" font-family="Inter, -apple-system, Segoe UI, PingFang SC, Microsoft YaHei, sans-serif">');
      parts.push('<rect x="' + vb.x + '" y="' + vb.y + '" width="' + vb.w + '" height="' + vb.h + '" fill="' + escHtml(bgFill) + '"></rect>');

      // 箭头定义
      parts.push('<defs><marker id="ex-arrow" viewBox="0 0 8 8" refX="7" refY="4" markerWidth="7" markerHeight="7" orient="auto-start-reverse"><path d="M0 0 L8 4 L0 8 z" fill="' + escHtml(line) + '"></path></marker></defs>');

      // 边
      var edges = treeEdges();
      (state.map ? state.map.edges || [] : []).forEach(function (e) {
        if (state.visible[e.source] && state.visible[e.target]) edges.push(e);
      });
      edges.forEach(function (edge) {
        var a = rectOf(edge.source), c = rectOf(edge.target);
        if (!a || !c) return;
        var p = edgePathBetween(a, c, state.map.layout || "right", settings().connection);
        var stroke = edge.tree ? line : (edge.color || "#d97757");
        var dash = edge.style === "dashed" ? ' stroke-dasharray="6 4"' : edge.style === "dotted" ? ' stroke-dasharray="2 4"' : "";
        parts.push('<path d="' + escHtml(p.d) + '" fill="none" stroke="' + escHtml(stroke) + '" stroke-width="1.5"' + dash + ' marker-end="url(#ex-arrow)"></path>');
        if (edge.label) {
          parts.push('<text x="' + p.labelX + '" y="' + p.labelY + '" font-size="11" fill="' + escHtml(fg) + '" text-anchor="middle" paint-order="stroke" stroke="' + escHtml(bgFill) + '" stroke-width="3">' + escHtml(edge.label) + "</text>");
        }
      });

      // 节点
      nodes.forEach(function (n) {
        var r = rectOf(n.id);
        if (!r) return;
        var fill = theme.nodeFill || "#ffffff";
        var text = escHtml(n.text || "");
        var icon = n.icon ? escHtml(n.icon) + " " : "";
        parts.push('<g class="mm-export-node">');
        parts.push('<rect x="' + r.x + '" y="' + r.y + '" width="' + r.w + '" height="' + r.h + '" rx="10" fill="' + escHtml(fill) + '" stroke="' + escHtml(line) + '" stroke-width="1"></rect>');
        if (typeof n.progress === "number" && n.progress > 0) {
          parts.push('<rect x="' + r.x + '" y="' + (r.y + r.h - 4) + '" width="' + (r.w * clamp(n.progress, 0, 100) / 100) + '" height="4" rx="2" fill="#3fa34d"></rect>');
        }
        parts.push('<text x="' + (r.x + 12) + '" y="' + (r.y + 22) + '" font-size="13" fill="' + escHtml(fg) + '">' + icon + text + "</text>");
        if (Array.isArray(n.tags) && n.tags.length) {
          parts.push('<text x="' + (r.x + 12) + '" y="' + (r.y + 40) + '" font-size="10" fill="' + escHtml(line) + '">' + n.tags.slice(0, 3).map(escHtml).join(" · ") + "</text>");
        }
        parts.push("</g>");
      });

      parts.push("</svg>");
      return parts.join("\n");
    }

    // ---- 销毁 ---------------------------------------------------------------

    function destroy() {
      state.flashTimers.forEach(clearTimeout);
      offDocAll();
      listeners.forEach(function (l) { l[0].removeEventListener(l[1], l[2], l[3]); });
      listeners = [];
      el.textContent = "";
      el.classList.remove("mm-canvas");
    }

    // 初始视口
    if (typeof host.getView === "function") {
      var v0 = host.getView();
      if (v0) state.view = { x: v0.x || 0, y: v0.y || 0, zoom: clamp(v0.zoom || 1, MIN_ZOOM, MAX_ZOOM) };
    }

    return {
      el: el,
      worldEl: world,
      svgEl: svg,
      setData: setData,
      render: render,
      fit: fit,
      focusNode: focusNode,
      zoomBy: zoomBy,
      setZoom: setZoom,
      getViewport: getViewport,
      setViewport: setViewport,
      centerOn: centerOn,
      exportSvg: exportSvg,
      getNodeEl: getNodeEl,
      destroy: destroy,
      setPresentation: setPresentation,
      getSelectionRect: getSelectionRect,
      flashNodes: flashNodes,
      setHighlight: setHighlight,
      startConnect: startConnect,
      getMap: getMap,
      beginEdit: beginEdit,
      // 与 app / host 调用方对齐的别名（app.editNode / app.onResize / SSE 编辑保护）。
      editNode: beginEdit,
      resize: onResize,
      isEditing: function () { return !!(state.editing && !state.editing.cancelled); }
    };
  }

  MM.Canvas = {
    create: create,
    NODE_W_DEFAULT: NODE_W_DEFAULT,
    MIN_ZOOM: MIN_ZOOM,
    MAX_ZOOM: MAX_ZOOM,
    edgePathBetween: edgePathBetween,
    // 导出纯函数便于测试
    _internals: { clamp: clamp, escHtml: escHtml, sizeOf: sizeOf, childrenOf: childrenOf }
  };

  if (typeof module !== "undefined" && module.exports) {
    module.exports = MM.Canvas;
  }
})(typeof window !== "undefined" ? window : this);
