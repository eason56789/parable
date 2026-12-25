/*!
 * web/mm/ai.js — 思维导图 AI 副驾面板（MM.AI）
 * 经典 IIFE，挂载 window.MM.AI = { create(container, host) }；
 * 同时提供 module.exports，便于 `node --check` 语法校验。
 *
 * 本模块只通过 host 契约方法与后端交互，不直接 fetch；所有动态文本均经 escHtml 转义。
 */
(function (global) {
  'use strict';

  const MM = (global.MM = global.MM || {});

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

  function fmtTime(ts) {
    // 优先复用 MM.core.fmtTime；core 缺失或报错时走本地兜底。
    if (MM.core && typeof MM.core.fmtTime === 'function') {
      try { return MM.core.fmtTime(ts); } catch (e) { /* fall through */ }
    }
    if (!ts) return '';
    const d = new Date(ts);
    if (isNaN(d.getTime())) return '';
    const pad = function (n) { return String(n).padStart(2, '0'); };
    const hm = pad(d.getHours()) + ':' + pad(d.getMinutes());
    if (d.toDateString() === new Date().toDateString()) return hm;
    return pad(d.getMonth() + 1) + '-' + pad(d.getDate()) + ' ' + hm;
  }

  function detectZh(host) {
    if (host && typeof host.lang === 'string') return host.lang === 'zh';
    if (host && typeof host.isZh === 'boolean') return host.isZh;
    if (typeof navigator !== 'undefined' && navigator.language) {
      return navigator.language.toLowerCase().indexOf('zh') === 0;
    }
    return true;
  }

  // ---------------------------------------------------------------------------
  // 快捷动作定义
  // 每个 action 的 instruction 都是可直接发给后端、驱动真实模型调用 mindmap_* 工具完成编辑的明确指令。
  // ---------------------------------------------------------------------------

  function buildActions(zh) {
    return [
      {
        id: 'generate',
        needsNode: false,
        label: zh ? '生成完整导图' : 'Generate map',
        instruction: function (ctx) {
          return '请基于当前导图主题（导图标题：「' + ctx.title + '」）生成/补全一份完整思维导图：' +
            '创建 4-7 个一级分支，每个一级分支下 2-4 个子节点；节点文本用简洁中文，' +
            '覆盖目标、范围、里程碑、风险、人员分工、下一步等方面；' +
            '保留导图中已有的节点与结构，不要删除未要求删除的内容。' +
            '先调用 mindmap_get 查看现状，再批量调用 mindmap_* 工具完成编辑。';
        }
      },
      {
        id: 'expand',
        needsNode: true,
        label: zh ? '扩展选中节点' : 'Expand node',
        instruction: function (ctx) {
          return '围绕选中节点「' + ctx.nodeText + '」（node_id: ' + ctx.nodeId +
            '）生成 3-6 个子节点，补充该主题下的关键要点、子任务或细节；' +
            '节点文本用简洁中文，保留其它节点与现有结构；' +
            '先调用 mindmap_get 查看现状，再调用 mindmap_* 工具完成编辑。';
        }
      },
      {
        id: 'organize',
        needsNode: false,
        label: zh ? '整理归类' : 'Organize',
        instruction: function () {
          return '按 MECE（相互独立、完全穷尽）原则重新整理当前导图：' +
            '把一级分支归类去重，调整同级顺序与父子归属，保留原有节点文本的含义，不要丢失已有信息；' +
            '先调用 mindmap_get 查看现状，再批量调用 mindmap_* 工具完成重组。';
        }
      },
      {
        id: 'simplify',
        needsNode: false,
        label: zh ? '精简压缩' : 'Simplify',
        instruction: function () {
          return '精简压缩当前导图：合并重复或含义相近的节点，把过长的节点文本压缩为简短要点，' +
            '删除冗余空节点；保留核心信息与整体结构；' +
            '先调用 mindmap_get 查看现状，再调用 mindmap_* 工具完成编辑。';
        }
      },
      {
        id: 'enrich',
        needsNode: false,
        label: zh ? '补充细节' : 'Enrich',
        instruction: function () {
          return '为当前导图补充可执行细节：在关键节点下增加具体做法、验收标准、依赖条件等子节点，' +
            '信息要可落地、可检查；不要删除现有节点；' +
            '先调用 mindmap_get 查看现状，再调用 mindmap_* 工具完成编辑。';
        }
      },
      {
        id: 'translate',
        needsNode: false,
        label: zh ? '翻译成英文' : 'Translate',
        instruction: function () {
          return '把导图中各节点文本翻译成英文（保留原有节点结构与属性）；可在 note 备注中保留原中文文本；' +
            '已有英文的节点保持不变；先调用 mindmap_get 查看现状，再用 update_node 批量翻译。';
        }
      },
      {
        id: 'todos',
        needsNode: false,
        label: zh ? '生成待办清单' : 'To-dos',
        instruction: function () {
          return '把导图中的要点转化为可执行的待办任务节点：为每个需要推进的要点新增/更新节点，' +
            'status 设为 todo，文本写成明确动作（动词开头）；保留规划类节点；' +
            '先调用 mindmap_get 查看现状，再调用 mindmap_* 工具完成编辑。';
        }
      },
      {
        id: 'review',
        needsNode: false,
        label: zh ? '复盘总结' : 'Review',
        instruction: function () {
          return '为当前导图增加一个「复盘总结」一级分支，下设「进展」「风险」「下一步」三个子分支，' +
            '根据现有导图内容填充对应的复盘要点；不删除原有节点；' +
            '先调用 mindmap_get 查看现状，再调用 mindmap_* 工具完成编辑。';
        }
      },
      {
        id: 'color',
        needsNode: false,
        label: zh ? '自动配色' : 'Colorize',
        instruction: function () {
          return '按一级分支为导图自动配色：为每个一级分支及其后代设置协调的 color 与 priority' +
            '（用 update_node 按分支着色）；风格统一、对比清晰；不要改动节点文本；' +
            '先调用 mindmap_get 查看现状，再调用 mindmap_* 工具完成编辑。';
        }
      },
      {
        id: 'gaps',
        needsNode: false,
        label: zh ? '检查遗漏' : 'Find gaps',
        instruction: function () {
          return '检查当前导图的遗漏与缺口：新增一个「待补充问题」一级分支，' +
            '把目前缺失但应覆盖的事项（如未明确的目标、依赖、风险、负责人、验收标准等）作为子节点列出并标注缺失项；' +
            '不删除现有节点；先调用 mindmap_get 查看现状，再调用 mindmap_* 工具完成编辑。';
        }
      }
    ];
  }

  // 活动类型 → 色点 class
  const KIND_DOT_CLASS = {
    ai: 'mm-ai__dot--ai',
    undo: 'mm-ai__dot--warn',
    redo: 'mm-ai__dot--warn',
    create: 'mm-ai__dot--create',
    ops: 'mm-ai__dot--ops',
    import: 'mm-ai__dot--import',
    team: 'mm-ai__dot--team'
  };

  function create(container, host) {
    if (!container) throw new Error('MM.AI.create: container 不能为空');
    host = host || {};
    const zh = detectZh(host);
    const actions = buildActions(zh);

    const state = {
      draft: '',            // textarea 草稿闭包保存，render 不覆盖
      contextEnabled: true,// 携带选中节点作为上下文，默认开
      busy: false,
      busyText: '',
      error: '',
      collapsed: false,
      sending: false,
      composing: false,
      lastInstruction: '',
      lastAction: '',
      lastNodeId: null,
      active: true
    };

    // -------------------------------------------------------------------------
    // 静态骨架
    // -------------------------------------------------------------------------

    container.classList.add('mm-ai');
    container.innerHTML =
      '<div class="mm-ai__head">' +
      '  <div class="mm-ai__headtitle">' +
      '    <span class="mm-ai__badge-dot" data-ai-badge-dot></span>' +
      '    <h3 class="mm-ai__title" data-ai-title></h3>' +
      '    <span class="mm-ai__badge" data-ai-badge></span>' +
      '  </div>' +
      '  <div class="mm-ai__headactions">' +
      '    <button type="button" class="mm-ai__iconbtn" data-ai-collapse aria-label="折叠/展开面板">' +
      '      <svg viewBox="0 0 16 16" width="14" height="14" aria-hidden="true">' +
      '        <path d="M4 6l4 4 4-4" fill="none" stroke="currentColor" stroke-width="1.6" stroke-linecap="round" stroke-linejoin="round"/>' +
      '      </svg>' +
      '    </button>' +
      '  </div>' +
      '</div>' +
      '<div class="mm-ai__body" data-ai-body>' +
      '  <p class="mm-ai__hint" data-ai-hint></p>' +
      '  <div class="mm-ai__ctx" data-ai-ctx></div>' +
      '  <div class="mm-ai__busy" data-ai-busy hidden>' +
      '    <span class="mm-ai__pulse" data-ai-pulse></span>' +
      '    <div class="mm-ai__busytext">' +
      '      <span class="mm-ai__busyline" data-ai-busyline></span>' +
      '      <span class="mm-ai__busysub" data-ai-busysub></span>' +
      '    </div>' +
      '  </div>' +
      '  <p class="mm-ai__err" data-ai-error hidden></p>' +
      '  <div class="mm-ai__field">' +
      '    <textarea class="mm-ai__input" data-ai-input rows="3" spellcheck="false"></textarea>' +
      '    <div class="mm-ai__btnrow">' +
      '      <button type="button" class="mm-ai__btn mm-ai__btn--primary" data-ai-send></button>' +
      '      <button type="button" class="mm-ai__btn" data-ai-clear></button>' +
      '    </div>' +
      '  </div>' +
      '  <div class="mm-ai__chips" data-ai-chips></div>' +
      '  <div class="mm-ai__rowactions">' +
      '    <button type="button" class="mm-ai__btn mm-ai__btn--ghost" data-ai-copy></button>' +
      '    <button type="button" class="mm-ai__btn mm-ai__btn--ghost" data-ai-openchat hidden></button>' +
      '  </div>' +
      '  <div class="mm-ai__activity">' +
      '    <h4 class="mm-ai__activitytitle" data-ai-activitytitle></h4>' +
      '    <ul class="mm-ai__activitylist" data-ai-activity></ul>' +
      '  </div>' +
      '</div>';

    const el = {
      title: container.querySelector('[data-ai-title]'),
      badge: container.querySelector('[data-ai-badge]'),
      badgeDot: container.querySelector('[data-ai-badge-dot]'),
      body: container.querySelector('[data-ai-body]'),
      hint: container.querySelector('[data-ai-hint]'),
      ctx: container.querySelector('[data-ai-ctx]'),
      busy: container.querySelector('[data-ai-busy]'),
      busyLine: container.querySelector('[data-ai-busyline]'),
      busySub: container.querySelector('[data-ai-busysub]'),
      error: container.querySelector('[data-ai-error]'),
      input: container.querySelector('[data-ai-input]'),
      send: container.querySelector('[data-ai-send]'),
      clear: container.querySelector('[data-ai-clear]'),
      chips: container.querySelector('[data-ai-chips]'),
      copy: container.querySelector('[data-ai-copy]'),
      openchat: container.querySelector('[data-ai-openchat]'),
      activity: container.querySelector('[data-ai-activity]'),
      activityTitle: container.querySelector('[data-ai-activitytitle]'),
      collapse: container.querySelector('[data-ai-collapse]')
    };

    el.input.placeholder = zh
      ? '描述想让 AI 对导图做的修改，例如：把「里程碑」分支细化成按月的任务节点。（Ctrl/⌘+Enter 发送）'
      : 'Describe the mindmap change (Ctrl/⌘+Enter to send).';

    // -------------------------------------------------------------------------
    // host 契约适配
    // -------------------------------------------------------------------------

    function getMap() {
      return typeof host.getMap === 'function' ? host.getMap() : null;
    }

    function getSel() {
      if (typeof host.getSelection === 'function') {
        const s = host.getSelection() || {};
        return { nodes: s.nodes || [], edges: s.edges || [], primary: s.primary || null };
      }
      return { nodes: [], edges: [], primary: null };
    }

    function notify(msg) {
      if (typeof host.toast === 'function') { host.toast(msg); }
    }

    function selectedNode(map, sel) {
      const id = sel.primary || (sel.nodes && sel.nodes[0]) || null;
      if (!id || !map || !map.nodes) return null;
      const n = map.nodes.find(function (x) { return x.id === id; });
      return n ? { id: id, text: n.text || '' } : null;
    }

    function nodePath(map, id) {
      if (MM.core && typeof MM.core.pathOf === 'function') {
        try {
          const p = MM.core.pathOf(map, id);
          if (Array.isArray(p)) {
            return p.map(function (n) { return n && (n.text || n.id || n); }).join(' / ');
          }
          if (typeof p === 'string') return p;
        } catch (e) { /* fall through */ }
      }
      return null;
    }

    // -------------------------------------------------------------------------
    // 剪贴板（clipboard API 失败时 fallback textarea + execCommand）
    // -------------------------------------------------------------------------

    function writeClipboard(text) {
      if (typeof navigator !== 'undefined' && navigator.clipboard && navigator.clipboard.writeText) {
        return navigator.clipboard.writeText(text).catch(function () {
          legacyCopy(text);
        });
      }
      legacyCopy(text);
      return Promise.resolve();
    }

    function legacyCopy(text) {
      const ta = document.createElement('textarea');
      ta.value = text;
      ta.style.position = 'fixed';
      ta.style.opacity = '0';
      ta.style.pointerEvents = 'none';
      document.body.appendChild(ta);
      ta.select();
      let ok = false;
      try { ok = document.execCommand('copy'); } catch (e) { ok = false; }
      ta.remove();
      if (!ok) throw new Error('clipboard unavailable');
    }

    // -------------------------------------------------------------------------
    // 自动高度
    // -------------------------------------------------------------------------

    function autoHeight() {
      const ta = el.input;
      if (!ta) return;
      ta.style.height = 'auto';
      ta.style.height = Math.min(ta.scrollHeight || 48, 160) + 'px';
    }

    // -------------------------------------------------------------------------
    // 发送
    // -------------------------------------------------------------------------

    async function submit(instruction, action, nodeIdOverride) {
      if (!state.active || state.sending) return;
      const map = getMap();
      const sel = getSel();
      const selNode = selectedNode(map, sel);

      const text = (instruction != null ? instruction : state.draft).trim();
      if (!text) {
        notify(zh ? '请先输入指令' : 'Type an instruction first');
        return;
      }

      let nid = null;
      if (state.contextEnabled) {
        nid = nodeIdOverride || (selNode && selNode.id) || null;
      }

      state.sending = true;
      state.error = '';
      render();

      try {
        await host.aiEdit({ instruction: text, action: action || 'custom', nodeId: nid });
        state.lastInstruction = text;
        state.lastAction = action || 'custom';
        state.lastNodeId = nid;
        state.draft = '';
        setBusy(true);
        notify(zh ? '已交给思维导图编辑师' : 'Mindmap editor started');
      } catch (err) {
        const msg = err && (err.message || String(err)) ? String(err.message || err) : '';
        state.error = msg || (zh ? 'AI 编辑失败，请重试' : 'AI edit failed');
        setBusy(false);
        notify(state.error);
      } finally {
        state.sending = false;
        render();
      }
    }

    function runAction(actionId) {
      const def = actions.find(function (a) { return a.id === actionId; });
      if (!def) return;
      const map = getMap();
      const sel = getSel();
      const selNode = selectedNode(map, sel);
      const ctx = {
        title: map && map.title || '',
        nodeText: selNode ? selNode.text : '',
        nodeId: selNode ? selNode.id : '',
        rootId: map && map.rootId || null
      };

      let nid = null;
      if (def.needsNode) {
        if (selNode) {
          nid = selNode.id;
        } else {
          // 需要选中节点但未选中：落到根节点处理，并提示。
          nid = map && map.rootId || null;
          notify(zh ? '未选中节点，将围绕根节点处理' : 'No node selected; will use root');
        }
      } else if (state.contextEnabled && selNode) {
        nid = selNode.id;
      }

      submit(def.instruction(ctx), def.id, nid);
    }

    // -------------------------------------------------------------------------
    // 状态
    // -------------------------------------------------------------------------

    function setBusy(busy, info) {
      state.busy = !!busy;
      if (busy) {
        state.busyText = (info && info.text) || (info && info.label) || '';
      } else {
        state.busyText = '';
      }
      render();
    }

    function onSse(ev) {
      if (!ev || !state.active) return;
      const type = ev.type || ev.event || '';
      const payload = ev.data || ev.payload || ev;

      if (type === 'team.mindmap') {
        const by = payload && (payload.by || payload.byKind);
        if (by === 'ai') {
          const label = payload && payload.label ? String(payload.label) : '';
          state.busyText = label ? (zh ? 'AI 已修改：' : 'AI modified: ') + label : '';
          render();
        }
      } else if (type === 'subagent.end') {
        const label = payload && payload.label ? String(payload.label) : '';
        if (label === '思维导图编辑师') {
          setBusy(false);
        }
      }
    }

    // -------------------------------------------------------------------------
    // 复制 / 打开对话
    // -------------------------------------------------------------------------

    function copyToChat() {
      const map = getMap();
      const sel = getSel();
      const selNode = selectedNode(map, sel);
      const lines = [];
      lines.push(zh ? '【思维导图 AI 编辑】' : '[Mindmap AI Edit]');
      if (map) {
        // 纯文本剪贴板内容不做 HTML 转义，否则 & < > 会变成实体乱码。
        lines.push((zh ? '导图：' : 'Map: ') + '「' + String(map.title || '') + '」' +
          ' (id: ' + String(map.id || '') + ', revision: ' + String(map.revision || 0) + ')');
      }
      if (selNode && state.contextEnabled) {
        const path = nodePath(map, selNode.id);
        lines.push((zh ? '选中节点：' : 'Selected node: ') + '「' + String(selNode.text || '') + '」' +
          (path ? '（路径：' + String(path) + '）' : '') +
          ' (id: ' + String(selNode.id || '') + ')');
      }
      const instr = state.draft.trim() || state.lastInstruction;
      if (instr) lines.push((zh ? '指令：' : 'Instruction: ') + instr);

      writeClipboard(lines.join('\n')).then(function () {
        notify(zh ? '已复制到剪贴板' : 'Copied to clipboard');
      }).catch(function () {
        notify(zh ? '复制失败，请手动复制' : 'Copy failed');
      });
    }

    function openChat() {
      if (typeof host.openChat === 'function') host.openChat();
    }

    // -------------------------------------------------------------------------
    // 渲染
    // -------------------------------------------------------------------------

    function renderCtx(map, sel) {
      if (!map) {
        el.ctx.innerHTML = '<div class="mm-ai__ctxnone">' + (zh ? '暂无导图' : 'No mindmap') + '</div>';
        return;
      }
      const selNode = selectedNode(map, sel);
      let html = '<div class="mm-ai__ctxmap">' +
        (zh ? '导图：' : 'Map: ') + '<b>「' + escHtml(map.title || '') + '」</b>' +
        ' · revision ' + escHtml(map.revision || 0) + '</div>';

      if (selNode) {
        html += '<label class="mm-ai__ctxsel">' +
          '<input type="checkbox" data-ai-ctx-toggle' + (state.contextEnabled ? ' checked' : '') + '>' +
          '<span>' + (zh ? '上下文：选中节点「' : 'Context: selected node "') +
          escHtml(selNode.text) + (zh ? '」' : '"') + '</span>' +
          '</label>';
      } else {
        html += '<div class="mm-ai__ctxnone">' +
          (state.contextEnabled
            ? (zh ? '未选中节点，将围绕整图处理' : 'No selected node; whole map in context')
            : (zh ? '已关闭选中节点上下文' : 'Selected-node context off')) +
          '</div>';
      }
      el.ctx.innerHTML = html;
    }

    function renderChips() {
      el.chips.innerHTML = actions.map(function (a) {
        const tip = a.instruction({ title: '', nodeText: '', nodeId: '' });
        return '<button type="button" class="mm-ai__chip" data-ai-action="' + escHtml(a.id) + '"' +
          ' title="' + escHtml(tip) + '" aria-label="' + escHtml(a.label) + '">' +
          escHtml(a.label) + '</button>';
      }).join('');
    }

    function renderActivity(map) {
      const list = (map && Array.isArray(map.activity)) ? map.activity.slice(-15).reverse() : [];
      el.activityTitle.textContent = zh ? '最近活动' : 'Recent activity';

      if (!list.length) {
        el.activity.innerHTML = '<li class="mm-ai__activityempty">' +
          (zh ? '暂无活动记录' : 'No activity yet') + '</li>';
        return;
      }

      el.activity.innerHTML = list.map(function (item) {
        const kind = item.kind || 'ops';
        const dotClass = KIND_DOT_CLASS[kind] || KIND_DOT_CLASS.ops;
        const byName = item.byName || (item.by === 'ai' ? 'AI' : (zh ? '用户' : 'User'));
        const nodeId = item.nodeId || '';
        const clickable = nodeId && map && map.nodes &&
          map.nodes.some(function (n) { return n.id === nodeId; });
        return '<li class="mm-ai__activityitem' + (clickable ? ' mm-ai__activityitem--link' : '') + '"' +
          (clickable ? ' data-nodeid="' + escHtml(nodeId) + '"' : '') + '>' +
          '<span class="mm-ai__dot ' + dotClass + '"></span>' +
          '<div class="mm-ai__activitybody">' +
          '  <div class="mm-ai__activitylabel">' + escHtml(item.label || '') + '</div>' +
          '  <div class="mm-ai__activitymeta">' + escHtml(byName) + ' · ' + escHtml(fmtTime(item.at)) + '</div>' +
          '</div>' +
          '</li>';
      }).join('');
    }

    function render() {
      if (!state.active) return;

      // 标题 / 徽标
      el.title.textContent = zh ? 'AI 编辑' : 'AI Edit';
      el.badge.textContent = state.busy ? (zh ? '编辑中' : 'Editing') : (zh ? '在线' : 'Online');
      el.badge.className = 'mm-ai__badge' + (state.busy ? ' mm-ai__badge--busy' : ' mm-ai__badge--online');
      el.badgeDot.className = 'mm-ai__badge-dot' + (state.busy ? ' mm-ai__badge-dot--busy' : ' mm-ai__badge-dot--online');

      el.hint.textContent = zh
        ? 'AI 会通过思维导图工具直接编辑当前导图；所有改动均可在服务端撤销回退。'
        : 'The AI edits this mindmap directly with mindmap tools; every change can be undone server-side.';

      // 折叠态保留草稿，仅隐藏 body
      el.body.style.display = state.collapsed ? 'none' : '';
      el.collapse.setAttribute('aria-label', state.collapsed
        ? (zh ? '展开面板' : 'Expand panel')
        : (zh ? '折叠面板' : 'Collapse panel'));
      el.collapse.title = el.collapse.getAttribute('aria-label');

      const map = getMap();
      const sel = getSel();
      renderCtx(map, sel);

      // 运行状态
      if (state.busy) {
        el.busy.hidden = false;
        el.busyLine.textContent = state.busyText || (zh ? '思维导图编辑师正在编辑…' : 'Mindmap editor is working…');
        el.busySub.textContent = zh ? '导图会实时更新，可用撤销回退' : 'Map updates live; undo is available';
      } else {
        el.busy.hidden = true;
        el.busyLine.textContent = '';
        el.busySub.textContent = '';
      }

      // 错误 + 重试
      if (state.error) {
        el.error.hidden = false;
        el.error.innerHTML = '<span class="mm-ai__errmsg">' + escHtml(state.error) + '</span>' +
          (state.lastInstruction
            ? '<button type="button" class="mm-ai__errretry" data-ai-retry>' + (zh ? '重试' : 'Retry') + '</button>'
            : '');
      } else {
        el.error.hidden = true;
        el.error.innerHTML = '';
      }

      // 按钮状态（不覆盖 textarea 草稿值）
      const sending = state.sending || state.busy;
      el.send.disabled = sending;
      el.send.textContent = state.sending
        ? (zh ? 'AI 正在编辑…' : 'AI working…')
        : (zh ? '发送' : 'Send');
      el.send.title = zh ? '发送指令（Ctrl/⌘+Enter）' : 'Send (Ctrl/⌘+Enter)';
      el.send.setAttribute('aria-label', el.send.title);

      el.clear.disabled = !state.draft && !state.error;
      el.clear.textContent = zh ? '清空' : 'Clear';
      el.clear.title = zh ? '清空指令输入' : 'Clear input';
      el.clear.setAttribute('aria-label', el.clear.title);

      renderChips(map);
      renderActivity(map);

      el.copy.textContent = zh ? '复制指令到对话' : 'Copy to chat';
      el.copy.title = zh ? '复制导图上下文与指令到剪贴板' : 'Copy map context and instruction to clipboard';
      el.copy.setAttribute('aria-label', el.copy.title);

      const hasOpenChat = typeof host.openChat === 'function';
      el.openchat.hidden = !hasOpenChat;
      if (hasOpenChat) {
        el.openchat.textContent = zh ? '在对话中继续' : 'Continue in chat';
        el.openchat.title = zh ? '转到主对话继续讨论' : 'Continue in main chat';
        el.openchat.setAttribute('aria-label', el.openchat.title);
      }

      autoHeight();
    }

    // -------------------------------------------------------------------------
    // 事件绑定（只绑一次，destroy 时清理）
    // -------------------------------------------------------------------------

    function onInput() {
      state.draft = el.input.value;
      state.error = '';
      autoHeight();
    }

    function onKeydown(ev) {
      if (state.composing) return; // 输入法组合期间不触发发送
      if ((ev.ctrlKey || ev.metaKey) && ev.key === 'Enter') {
        ev.preventDefault();
        submit();
      }
    }

    function onCollapse() {
      if (typeof host.toggleAiPanel === 'function') {
        host.toggleAiPanel();
        return;
      }
      state.collapsed = !state.collapsed;
      render();
    }

    function onCtxChange(ev) {
      const t = ev.target;
      if (t && t.matches && t.matches('[data-ai-ctx-toggle]')) {
        state.contextEnabled = t.checked;
        render();
      }
    }

    function onChips(ev) {
      const chip = ev.target.closest ? ev.target.closest('[data-ai-action]') : null;
      if (!chip) return;
      runAction(chip.getAttribute('data-ai-action'));
    }

    function onActivity(ev) {
      const li = ev.target.closest ? ev.target.closest('li[data-nodeid]') : null;
      if (!li) return;
      const id = li.getAttribute('data-nodeid');
      const map = getMap();
      if (!map || !map.nodes || !map.nodes.some(function (n) { return n.id === id; })) return;
      if (typeof host.setSelection === 'function') {
        host.setSelection({ nodes: [id], edges: [], primary: id });
      }
      if (typeof host.focusNode === 'function') host.focusNode(id);
    }

    function onError(ev) {
      const btn = ev.target.closest ? ev.target.closest('[data-ai-retry]') : null;
      if (!btn) return;
      submit(state.lastInstruction, state.lastAction, state.lastNodeId);
    }

    function onCompositionStart() { state.composing = true; }
    function onCompositionEnd() { state.composing = false; }

    el.input.addEventListener('input', onInput);
    el.input.addEventListener('keydown', onKeydown);
    el.input.addEventListener('compositionstart', onCompositionStart);
    el.input.addEventListener('compositionend', onCompositionEnd);
    function onSend() { submit(); }

    function onClear() {
      state.draft = '';
      state.error = '';
      el.input.value = '';
      autoHeight();
      render();
      el.input.focus();
    }

    el.send.addEventListener('click', onSend);
    el.clear.addEventListener('click', onClear);
    el.collapse.addEventListener('click', onCollapse);
    el.ctx.addEventListener('change', onCtxChange);
    el.chips.addEventListener('click', onChips);
    el.activity.addEventListener('click', onActivity);
    el.error.addEventListener('click', onError);
    el.copy.addEventListener('click', copyToChat);
    el.openchat.addEventListener('click', openChat);

    render();

    // -------------------------------------------------------------------------
    // 对外实例
    // -------------------------------------------------------------------------

    function focusInput() {
      if (el.input) el.input.focus();
    }

    function destroy() {
      state.active = false;
      el.input.removeEventListener('input', onInput);
      el.input.removeEventListener('keydown', onKeydown);
      el.input.removeEventListener('compositionstart', onCompositionStart);
      el.input.removeEventListener('compositionend', onCompositionEnd);
      el.send.removeEventListener('click', onSend);
      el.clear.removeEventListener('click', onClear);
      el.collapse.removeEventListener('click', onCollapse);
      el.ctx.removeEventListener('change', onCtxChange);
      el.chips.removeEventListener('click', onChips);
      el.activity.removeEventListener('click', onActivity);
      el.error.removeEventListener('click', onError);
      el.copy.removeEventListener('click', copyToChat);
      el.openchat.removeEventListener('click', openChat);
      container.innerHTML = '';
      container.classList.remove('mm-ai');
    }

    return {
      render: render,
      setBusy: setBusy,
      onSse: onSse,
      destroy: destroy,
      focusInput: focusInput
    };
  }

  MM.AI = { create: create };

  if (typeof module !== 'undefined' && module.exports) {
    module.exports = MM.AI;
  }
})(typeof window !== 'undefined' ? window : globalThis);
