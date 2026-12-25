// Mock Anthropic Messages API for the Team Mindmap E2E test.
//
// Scenario under test:
//   - The root session asks a normal question: the mock streams a plain text
//     answer, no tool call.
//   - The mindmap editor subagent (spawned by POST /api/mindmaps/{id}/ai) is
//     recognised by the task marker embedded in its first prompt. Its first
//     turn calls `mindmap_create`, the second calls `mindmap_apply` with
//     add_node / update_node / add_edge, the third returns a plain summary.
//
// The mindmap tool names / arguments mirror the shared contract in
// docs/design/team-mindmap.md section 4.4. The mock does not know the real
// revision, so it never echoes one back; the server is expected to fill in
// the current revision when the caller omits it.
//
// Run:  node tests/mock-llm-mindmap.mjs <port>

import http from 'node:http';
import fs from 'node:fs';

const PORT = Number(process.argv[2] || 8911);

// Marker copied into the subagent's system prompt / task by the /ai endpoint.
const EDITOR_MARKER = '思维导图编辑师';

function sse(res, obj) {
  res.write(`event: ${obj.type || 'message'}\n`);
  res.write(`data: ${JSON.stringify(obj)}\n\n`);
}

function split(s, n = 12) {
  const out = [];
  for (let i = 0; i < s.length; i += n) out.push(s.slice(i, i + n));
  return out;
}

function emitText(res, index, text) {
  sse(res, { type: 'content_block_start', index, content_block: { type: 'text', text: '' } });
  for (const chunk of split(text)) {
    sse(res, { type: 'content_block_delta', index, delta: { type: 'text_delta', text: chunk } });
  }
  sse(res, { type: 'content_block_stop', index });
}

function emitToolUse(res, index, id, name, input) {
  sse(res, { type: 'content_block_start', index, content_block: { type: 'tool_use', id, name, input: {} } });
  const args = JSON.stringify(input);
  for (const chunk of split(args)) {
    sse(res, { type: 'content_block_delta', index, delta: { type: 'input_json_delta', partial_json: chunk } });
  }
  sse(res, { type: 'content_block_stop', index });
}

function calledTools(messages) {
  const names = [];
  for (const m of messages) {
    if (!Array.isArray(m.content)) continue;
    for (const b of m.content) if (b && b.type === 'tool_use') names.push(b.name);
  }
  return names;
}

/** The editor subagent runs in its own session; its first message carries the marker. */
function isEditorTurn(messages) {
  const first = messages[0];
  if (!first) return false;
  return JSON.stringify(first.content || '').includes(EDITOR_MARKER);
}

const server = http.createServer((req, res) => {
  if (req.method !== 'POST' || !req.url.endsWith('/v1/messages')) {
    res.writeHead(404).end('not found');
    return;
  }
  let body = '';
  req.on('data', (c) => (body += c));
  req.on('end', () => {
    let payload = {};
    try { payload = JSON.parse(body); } catch (e) {}
    const messages = payload.messages || [];

    if (process.env.MOCK_LOG) {
      fs.appendFileSync(process.env.MOCK_LOG,
        'CALL msgs=' + messages.length + ' tools=' + JSON.stringify(calledTools(messages)) +
        ' first=' + JSON.stringify(messages[0] && messages[0].content).slice(0, 120) + '\n');
    }

    res.writeHead(200, {
      'content-type': 'text/event-stream',
      'cache-control': 'no-cache',
      connection: 'keep-alive',
    });

    sse(res, {
      type: 'message_start',
      message: {
        id: 'msg_mock', type: 'message', role: 'assistant',
        model: payload.model || 'mock-model',
        usage: { input_tokens: 42, output_tokens: 0 },
      },
    });

    let stopReason = 'end_turn';

    if (isEditorTurn(messages)) {
      const tools = calledTools(messages);
      if (!tools.includes('mindmap_create')) {
        // Turn 1: create a fresh map from a small tree.
        emitText(res, 0, '我先创建一张思维导图，再补充节点。');
        emitToolUse(res, 1, 'toolu_mm_create', 'mindmap_create', {
          title: 'AI 生成导图',
          template: 'blank',
          tree: {
            text: 'AI 生成导图',
            children: [{ text: '分支一' }, { text: '分支二' }],
          },
        });
        stopReason = 'tool_use';
      } else if (!tools.includes('mindmap_apply')) {
        // Turn 2: add / update / link nodes in one batch.
        emitText(res, 0, '在导图上补充节点并关联两个分支。');
        emitToolUse(res, 1, 'toolu_mm_apply', 'mindmap_apply', {
          label: 'AI 扩充分支',
          ops: [
            { op: 'add_node', text: '子节点 A' },
            { op: 'add_node', text: '子节点 B' },
            {
              op: 'update_node',
              node_id: 'n-3',
              text: '分支一（已整理）',
              status: 'doing',
              priority: 'high',
              tags: ['mock'],
            },
            { op: 'add_edge', source: 'n-3', target: 'n-4', kind: 'relation', label: '关联' },
          ],
        });
        stopReason = 'tool_use';
      } else {
        // Turn 3: plain summary.
        emitText(res, 0, '导图已更新：新增了分支与关联节点。');
      }
    } else {
      // Root session: plain answer, no tools.
      emitText(res, 0, '已收到你的消息，思维导图用例通过 mock 模型应答。');
    }

    sse(res, {
      type: 'message_delta',
      delta: { stop_reason: stopReason, stop_sequence: null },
      usage: { output_tokens: 21 },
    });
    sse(res, { type: 'message_stop' });
    res.end();
  });
});

server.listen(PORT, '127.0.0.1', () => {
  console.log(`mock anthropic llm (mindmap) on http://127.0.0.1:${PORT}/v1/messages`);
});
