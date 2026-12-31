# Parable 后端对接指南

> 面向「重写前端」场景。后端无需改动：Parable 的桌面壳只负责启动本地服务并承载一个 WebView；会话、模型、工具、文件、Git、浏览器、终端等能力全部由 `crates/harness` 的 HTTP + SSE 服务提供。
>
> 依据源码：`crates/harness/src/server.rs`、`server/routes/*.rs`、`agent.rs`、`session.rs`、`provider/mod.rs`、`config.rs`。接口以当前源码为准。

---

## 1. 前端与后端如何连接

### 1.1 运行形态

```text
┌────────────────────┐      启动、注入窗口       ┌──────────────────────────┐
│ 桌面壳 crates/app  │ ───────────────────────▶ │ 嵌入 WebView / 你的新前端  │
└─────────┬──────────┘                          └─────────────┬────────────┘
          │ 启动 Axum 服务（127.0.0.1:7789）                    │ HTTP + SSE
          ▼                                                    ▼
┌──────────────────────────────────────────────────────────────────────────┐
│ harness：/api/*、静态资源（web/）、/overlay、/mm、/pkg                      │
└──────────────────────────────────────────────────────────────────────────┘
```

- 默认监听 `127.0.0.1:7789`，端口可配置；启动时随机生成一次性 token。
- 桌面壳打开 `http://127.0.0.1:7789/?token=<token>`。
- 当 `GET /` 或 `/index.html` 带有效 token 时，服务端会在 HTML `<head>` 中注入：

```html
<script>window.__PARABLE_TOKEN="...";</script>
```

- 数据目录：`~/.parable/`（Windows 为 `%USERPROFILE%\.parable`）
  - `config.toml` 主配置
  - `uploads/` 上传附件
  - 会话存储、压缩归档、checkpoints 等也在该目录下。

### 1.2 重写前端时的接入方式

| 方案 | 做法 | 建议 |
|---|---|---|
| A. 替换现有 Web 前端 | 替换 `web/` 产物（或改造服务端静态资源路由），仍由 harness 同源提供页面 | 最省事：免 CORS、免 token 握手，直接读 `window.__PARABLE_TOKEN` |
| B. 独立桌面壳 / 移动端 | 自己启动（或连接已有）harness，使用 `X-Parable-Token` 调 `/api/*` | 需要自己处理 token 获取与 CORS（见下） |

**CORS 提醒**：后端没有 CORS 中间件，不输出 `Access-Control-Allow-*`。浏览器里从 `file://`、`http://localhost:xxxx` 等其它源直接 `fetch` 会被浏览器拦截。做法三选一：

1. 让前端页面由 harness 同源提供（推荐）；
2. 桌面壳用原生 HTTP 能力/IPC 代理请求；
3. 在自己的壳里加本地反向代理（同源转发到 `127.0.0.1:7789`）。

### 1.3 鉴权

支持两种凭证携带方式：

```http
X-Parable-Token: <token>
```

或查询参数（`EventSource` 不能设自定义请求头时使用）：

```text
/api/events?token=<token>
```

- **不支持** `Authorization: Bearer`，没有 Cookie 鉴权。
- 除 `/`、`/index.html`、静态资源与 `/health` 外，所有 `/api/*` 都要求鉴权。
- 失败：`401 {"error":"bad token"}`。

### 1.4 Host / Origin 防护

- `Host` 必须匹配 `127.0.0.1:<port>`、`localhost:<port>` 或配置的 `allowed_hosts`（`--allow-host` / 配置项）。
- 带 `Origin`（或 `Referer`）时同样校验来源，失败 `403 {"error":"origin not allowed"}` / `{"error":"referer not allowed"}`。
- 远程/手机访问需要显式开启：`--bind 0.0.0.0 --allow-host <手机访问用的 IP 或域名>`。
- 配对深链格式：`parable://connect?host=<host>&port=<port>&token=<token>&name=<name>`。

### 1.5 通用约定

- JSON 请求/响应，UTF-8；时间戳为毫秒（`u64`）。
- 路径一般是宿主机绝对路径；`workspace` 为空串表示“不在项目中”。
- 常见错误响应：`400/401/403/404/409/500 + {"error":"..."}`；部分接口返回 `{"ok":false,"message":"..."}`。
- 路由前缀：除特别说明外，下表路径都需加 `/api`。

---

## 2. 核心数据模型

### 2.1 会话元数据 `SessionMeta`

`POST /api/session/new` 返回 `{ "session": SessionMeta }`；`GET /api/sessions` 的 `sessions[]` 在元数据上额外附带实时 `state`。

```json
{
  "id": "s_9f2a1b3c4d5e",
  "title": "重构解析器",
  "workspace": "D:\\work\\repo",
  "created_at": 1767229200000,
  "updated_at": 1767229250000,
  "archived": false,
  "side": false,
  "model": "deepseek/deepseek-chat",
  "minimal_mode": false,
  "outcome": "ok",
  "state": "ok"
}
```

- `state`（列表接口实时计算）：`waiting`（有 `ask_user` 待回答）> `running` > `failed` > `ok`。
- `side: true` 是右侧“侧聊”专用会话，主对话列表不要认领它。
- `outcome`：最近一轮结局，常见 `ok` / `failed`。

### 2.2 消息 `StoredMessage`

`GET /api/sessions/{id}/messages?ui=1`（界面推荐）：

```json
{
  "messages": [
    {
      "role": "user",
      "parts": {
        "User": [
          { "Text": "解释一下这个仓库" },
          { "File": { "name": "a.png", "path": "C:\\...\\uploads\\x.png", "size": 1024 } }
        ]
      },
      "displays": [],
      "turn_id": "t_1a2b3c",
      "ts": 1767229200000,
      "duration_ms": 0,
      "rpc_id": "client-opt-1"
    },
    {
      "role": "assistant",
      "parts": {
        "Assistant": [
          { "Thinking": { "text": "...", "signature": "...", "ms": 1200 } },
          { "Text": "这个仓库是一个..." },
          { "ToolUse": { "id": "call_1", "name": "read_file", "args": { "path": "README.md" } } }
        ]
      },
      "displays": [
        { "kind": "read", "path": "README.md", "total": 120, "lines": [{ "n": 1, "text": "# Parable" }] }
      ],
      "turn_id": "t_1a2b3c",
      "ts": 1767229201000,
      "duration_ms": 3200
    }
  ],
  "turnStats": { "t_1a2b3c": { "ms": 3200, "usage": { "...": "..." } } },
  "compactions": [],
  "workspace": "D:\\work\\repo",
  "minimalMode": false
}
```

要点：

- `parts` 是 **按角色命名的对象**，不是数组：`{"User":[...]}` / `{"Assistant":[...]}`。
- 消息枚举外部标签形式：
  - 用户侧 part：`Text`、`File {name,path,size}`、`Image {media_type,data}`、`ToolResult {id,content,is_error}`。
  - 助手侧 part：`Text`、`Thinking {text,signature,ms}`、`ToolUse {id,name,args}`。
- 工具调用和结果拆成两条存储消息：assistant 带 `ToolUse`，随后一条 user 带 `ToolResult`；`displays[]` 与消息内工具顺序对齐，供前端重放富卡片。
- `ui=1` 会：去掉与 `displays` 重复的内嵌 `Image`、在已有 display 时裁掉冗余 `ToolResult.content`，并附带 `turnStats`、`compactions` 元数据。**重建前端应默认使用 `?ui=1`**；不带时返回完整版，额外包含 `neutral`（标准化 `Msg[]`）。
- 支持 `?limit=N` 只取最近 N 条（配合 `ui=1`）。
- 压缩归档正文懒加载：`GET /api/sessions/{id}/compactions/{cid}` 返回 `{ "archive": { ..., "messages": [...] } }`。

### 2.3 工具展示数据 `display`

`tool.result.display` 与消息 `displays[]` 使用同一结构，按 `kind` 分发渲染：

| kind | 主要字段 | 说明 |
|---|---|---|
| `plain` | `text` | 纯文本 |
| `diff` | `path`, `old_text`, `new_text`, `added`, `removed` | 编辑 diff |
| `read` / `code` | `path`, `total`, `lines:[{n,text}]` | 文件内容 |
| `search` | `pattern`, `total`, `hits:[...]` | grep/glob 结果 |
| `shell` | `command`, `cwd`, `output`, `exit`, `ok` | 终端命令 |
| `web` | `title`, `url`, `snippet`, `results` | 搜索/网页 |
| `image` | `path`/`url`, `width`, `height` | 图片预览 |
| `question` | `question`, `options`, `answer` | `ask_user` |
| `plan` | `plan` 对象 | 计划面板 |
| `subagent` | `agentId`, `name`, `label`, `status`, `result` | 子智能体 |
| `attention` | `title`, `message` | 需注意提示 |
| `json` / 其它 | 原始对象 | 兜底按 JSON 渲染 |

前端**不要硬编码全部工具名**：渲染卡片前先请求 `GET /api/tools` 获取当前工具定义（含动态 MCP 工具、开关状态）。

### 2.4 Token 用量

```json
{
  "input_tokens": 1234,
  "output_tokens": 567,
  "cache_read_input_tokens": 0,
  "cache_creation_input_tokens": 0
}
```

- 会话累计用量在 `session.usage`，每轮增量在 `turn.end.usage`。
- `/api/usage` 返回账户级聚合；`/api/telemetry` 返回当前运行轮次实时数据。

---

## 3. 聊天主链路

### 3.1 发送消息 `POST /api/chat`

```json
{
  "session_id": "s_xxx",
  "text": "帮我修这个 bug",
  "attachments": [
    { "path": "C:\\Users\\...\\uploads\\173...-a.png", "name": "a.png", "size": 12345 }
  ],
  "model": "deepseek/deepseek-chat",
  "permission_mode": "ws",
  "thinking_level": 2,
  "plan_mode": false,
  "delivery": "queue",
  "retry": false,
  "rpc_id": "client-opt-1",
  "minimal_mode": false
}
```

| 字段 | 说明 |
|---|---|
| `session_id` | 空串时由后端新建会话（自动按文本生成标题，重新读取配置中的 workspace） |
| `text` / `attachments` | 至少一个非空；附件先走 `/api/attachments` 上传拿 `path` |
| `model` | `provider/model`，空串用当前配置；模型不可用直接 `409` |
| `permission_mode` | `ask` / `ws` / `full`，空串沿用配置 |
| `thinking_level` | 思考深度，空串/缺省用配置 |
| `plan_mode` | 计划模式：只读探索、`submit_plan` 后等待批准再执行 |
| `delivery` | 运行中发消息的投递方式：`queue`（默认入队）或 `steer`（下一步骤边界注入） |
| `retry` | `true` 时要求已有 `session_id`，不追加用户消息、直接基于现有历史重跑 |
| `rpc_id` | 可选客户端消息 ID；落库后的 user 消息会带 `rpcId`，用于消除乐观气泡 |
| `minimal_mode` | 可选，极简模式（简化系统提示与工具暴露），写入会话元数据 |

**响应**：

```json
{ "sessionId": "s_xxx", "turnId": "t_xxx" }
```

运行中再次提交时（按 `delivery` 入队）：

```json
{
  "sessionId": "s_xxx",
  "queued": true,
  "pendingId": "p_xxx",
  "mode": "queue",
  "fallbackReason": null
}
```

### 3.2 事件流 `GET /api/events`

- `GET /api/events?token=<token>&since=<seq>&session=<id>`（`session` 可选）
- 同源前端可以直接 `new EventSource('/api/events?session=' + id)`（cookie 不需要，但 `EventSource` 不能加 header；同源页面其实可以在 URL 上带 token，也可改用自己的 fetch SSE 解析器以使用 header）。
- 响应 `Content-Type: text/event-stream`。
- **没有 `event:` 字段，没有 `id:` 字段**；服务端用默认 message 事件，每帧只有一个 `data: <json>`；空行分隔；`:` 开头是 keepalive 注释，忽略。
- 每 15–20 秒有 keepalive 注释。

统一事件信封（payload 被 `flatten` 到顶层）：

```json
{
  "type": "text.delta",
  "sessionId": "s_xxx",
  "seq": 42,
  "ts": 1767229200123,
  "turnId": "t_xxx",
  "text": "Hello"
}
```

| 字段 | 说明 |
|---|---|
| `type` | 事件名，前端按它分发 |
| `sessionId` | 所属会话；`""` 表示全局事件 |
| `seq` | 全局单调递增序号（从 1 开始），用于续传去重 |
| `ts` | 毫秒时间戳 |

**握手与断线续传**：

1. 建连第一条是 `hello`：`{"type":"hello","sessionId":"","seq":0,"ts":...,"replay":3,"latest":118}`。
2. 客户端维护已见最大 `seq`，重连时带 `?since=<maxSeq>`（也支持 `Last-Event-ID` 头）。
3. 如果 `since` 太旧，会先收到 `events.lost`（可能带 `dropped`）。此时**必须重新拉取当前会话的 `/sessions/{id}/messages?ui=1` 和 `/turn/running`** 做全量对齐。
4. 环形回放缓冲约 4096 条；广播跟不上时会发 `events.lost`。
5. 事件 `seq=0` 的合成事件（`hello`、无 seq 的 `events.lost`）不参与去重序号。

**`?session=` 过滤规则**：带 `session` 时只收该会话的事件 **以及 `sessionId=""` 的全局事件**；不带则收全部。

### 3.3 完整事件目录（按功能）

#### A. 回合与流式输出

| type | 关键字段 | 前端处理 |
|---|---|---|
| `turn.start` | `turnId`, `model`, `text` | 标记运行中，准备流式缓冲 |
| `text.delta` | `turnId`, `text` | 追加显示文本 |
| `reasoning.delta` | `turnId`, `text` | 追加思考内容 |
| `text.done` | `turnId`, `text` | 该步文本最终值；后续会落库 |
| `tool.call` | `turnId`, `callId`, `tool`, `title`, `args` | 立即渲染工具调用中卡片 |
| `tool.result` | `turnId`, `callId`, `tool`, `ok`, `title`, `display`, `output` | 用 `display` 替换/补全卡片；`output` 是交给模型的原始结果（可能很长） |
| `tool.progress` | `callId`, `chunk` | 后台 shell 实时输出追加 |
| `step.persisted` | `turnId`, `role` (`user`\|`assistant`) | 该步已写入会话文件；丢弃该步本地流式缓冲，以下次拉取或本地补全为准 |
| `turn.end` | `turnId`, `ms`, `stopReason`, `usage`, `modelMs`, `toolMs`, `ttftMs`, `contextLimit`(可选) | 结束运行态，更新用量/耗时；`stopReason`: `end_turn` / `cancelled` / `max_steps` / `error` |
| `error` | `turnId`, `message`, `fatal` | 展示错误；`fatal=true` 通常紧跟 `turn.end` |
| `status` | `rounds`, `tps`, `modelMs`, `toolMs`, `ttftMs`, `tokens{total,cacheHit,uncached,cacheRead,output}`, `context{used,limit,system,tools,messages}` | 刷新状态栏/上下文用量条。另有一种仅 `{note:"compacted"}` |
| `model.retry` | `turnId`, `attempt`, `maxRetries`, `delayMs`, `error` | 显示重试提示 |
| `model.fallback` | `from{provider,model}`, `to{...}`, `reason` | 提示模型回退 |
| `model.auto` | `provider`, `model`, `reason` | 模型被自动切换 |
| `persist.error` | `turnId`(可能无), `role`, `error` | 落盘失败提示 |
| `compaction` | `turnId`, `compacted`, `remaining`, `manual`(手动才有), `archiveId` | 插入“已压缩”分隔条，点击可拉归档 |
| `persist.error` | 同上 | |

`turn.end` 的 `stopReason="error"` 可能只有 `turnId/ms/stopReason`，前端必须容忍字段缺失。

#### B. 会话与后台状态

| type | 关键字段 |
|---|---|
| `session.start` | `title`, `workspace`, `side`, 可选 `forkedFrom`；`sessionId` 与会话 ID 一致 |
| `session.archived` | `id`, `archived` |
| `session.updated` / `session.title`（若出现） | 以当前源码发布为准，前端以 `type` 兜底刷新列表即可 |
| `background.done` | `sessionId`, `note`（后台任务结束唤醒提示） |

#### C. 权限、提问、计划、目标

| type | 关键字段 | 回应接口 |
|---|---|---|
| `permission.request` | `callId`, `tool`, `path`, `risk`, `reason`, `diffPreview` | `POST /api/permission` `{call_id, decision:"once"\|"always"\|"deny"}` |
| `permission.resolved`（注意键名是 `id` 不是 `callId`） | `id`, `decision` | — |
| `question` | `callId`, `question`, `options[]` | `POST /api/answer` `{call_id, answer}` |
| `question.resolved` | `callId`, `answer`, `auto` | 仅超时自动回答时发出 |
| `plan.update` | `plan{active,current,versions[]}`, 可选 `version` | 打开计划面板；用 `/sessions/{id}/plan/*` 批准/反馈/退出 |
| `goal` | 三种形态：`{goal:{...}}`、`{status, reason}`、`{status:"active", rounds, maxRounds}` | 见 `/sessions/{id}/goal` |

重连后恢复：`GET /api/pending`（全局挂起权限请求）+ `GET /api/sessions/{id}/pending`（待发送队列）+ `GET /api/sessions/{id}/plan` + `GET /api/sessions/{id}/goal`。

#### D. 排队 / Steer

| type | 关键字段 |
|---|---|
| `pending.changed` | `pending: PendingInput[]`（全量替换） |
| `pending.queued` | `item: PendingInput`, `mode` |
| `queue.started` | `pendingId`, `turnId` |
| `queue.error` | `pendingId`, `message` |
| `steer.drained` | `turnId`, `pendingId`, `text` |
| `steer.fallback` | `turnId`, `items: PendingInput[]` |

`PendingInput` 兼容 `queue` / `steer` 两种 kind，常见字段：`id`, `kind`, `text`, `attachments`, `createdAt`, `fallbackReason`（可选）。

#### E. 子智能体 / 团队

| type | 关键字段 |
|---|---|
| `subagent.start` | `agentId`, `name`, `label` |
| `subagent.say` | `agentId`, `name`, `label`, `text` |
| `subagent.result` | `agentId`, `name`, `label`, `result`, `error` |
| `subagent.end` | `agentId`, `name`, `label`, `status` (`done`/`failed`/`cancelled`/`running`), `result`, `error` |
| `team.mode` | `enabled` |
| `team.task` | `taskId`, `status`, `revision`, 可选 `subject`, `owner` |

注意：`subagent.*` 事件的 `sessionId` 是**父会话 ID**，`agentId` 才是子会话/子智能体 ID。

#### F. 终端、接管、计时任务

| type | 关键字段 |
|---|---|
| `term.start` | `id`, `callId`, `command`, `cwd`, `at`（`sessionId=""`） |
| `term.end` | `id`, `callId`, `exit`, `ok`, 可选 `killed` |
| `takeover.request` | `callId`, `tool` |
| `takeover.active` | `active` |
| `takeover.step` | `step`（≤10 字中文摘要）, `tool` |
| `takeover.ended` | `graceMs` |
| `schedule.updated` | 整个 Schedule `Task` 对象平铺（`sessionId=""`） |

> 前端不需要认识所有事件才能工作：未知 `type` 应静默忽略并保留 `seq` 推进。

### 3.4 中断

`POST /api/interrupt`

```json
{ "session_id": "s_xxx" }
```

响应 `{"interrupted": true|false}`。会取消当前 turn、释放挂起的权限/提问/接管确认，后续通常收到 `turn.end(stopReason="cancelled")`。

### 3.5 自愈核对

- `GET /api/turn/running?session=<id>` → `{ "running": bool }`
- 前端在以下时机调用：SSE `hello`/`events.lost` 之后、页面重新可见、显示“生成中”但长时间无事件时。
- 若本地认为运行中、服务端返回 `false`，立即复位本地运行态并拉一次消息。
- `GET /api/telemetry` 可拿当前运行轮次的实时耗时/输出速度用于状态栏。

### 3.6 首次完整握手建议

```text
1. GET /api/status                   → 版本、当前模型/权限/工作区
2. GET /api/config                   → 完整配置（API Key 打码）
3. GET /api/models                   → 可选模型列表
4. GET /api/sessions                 → 侧栏会话列表
5. EventSource /api/events?token=…&since=0
6. GET /api/pending                  → 恢复挂起权限弹窗
7. GET /api/workspaces               → 工作区
8. GET /api/tools                    → 工具定义/开关
9. 选会话：GET /api/sessions/{id}/messages?ui=1
          GET /api/sessions/{id}/pending
          GET /api/sessions/{id}/plan
          GET /api/sessions/{id}/goal
          GET /api/turn/running?session={id}
```

---

## 4. REST API 参考

### 4.1 会话管理

| 方法 & 路径 | 请求 / 说明 | 响应 |
|---|---|---|
| `GET /api/sessions?q=&limit=200` | `q` 关键词；`limit` 1–1000，默认 200 | `{sessions[], total, limited}`，元素含 `state` |
| `POST /api/session/new` | `{workspace?, title?, side?}` | `{session: SessionMeta}`，并广播 `session.start` |
| `POST /api/session/fork` | `{session_id, title?, side?, at?, workspace?}`；`at` 为截断下标（排他） | fork 后的会话；广播 `session.start(forkedFrom)` |
| `PATCH /api/sessions/{id}` | 标题、模型、归档等元数据补丁（只传要改的字段） | 更新后的会话 |
| `DELETE /api/sessions/{id}` | 删除整个会话 | 结果 |
| `GET /api/sessions/{id}/messages` | `?ui=1`（推荐）、`?limit=N` | 见 2.2 |
| `DELETE /api/sessions/{id}/messages` | 截断/清空该会话消息（body 按源码，用于重新生成前裁剪历史） | 结果 |
| `PATCH /api/sessions/{id}/messages/{idx}` | 编辑第 `idx` 条消息（如修改历史用户消息） | 结果 |
| `DELETE /api/sessions/{id}/messages/{idx}` | 删除第 `idx` 条及之后/该条消息 | 结果 |
| `GET /api/sessions/{id}/compactions/{cid}` | 读取压缩归档原文 | `{archive}` |
| `POST /api/sessions/{id}/compact` | 手动压缩；可带模型 | 压缩结果 + `archiveId`，广播 `compaction` |
| `POST /api/sessions/{id}/archive` / `unarchive` | 归档 / 取消归档 | 会话 |
| `GET /api/sessions/{id}/prompt` | 读取该会话生效的完整系统提示词（含注入、占位符展开后的结果） | prompt 文本/结构 |
| `POST /api/sessions/{id}/messages/{idx}/retry` | 从指定消息重试/重生成（追加 hidden 指令空 prompt 重跑，不改写原有消息） | 新 turn 信息 |
| `GET /api/search/messages?q=` | 跨会话全文搜索 | `{hits[]}` |
| `GET /api/sessions/export` | 导出所有会话 | 导出 JSON |
| `POST /api/sessions/import` | 导入会话导出 | 结果 |
| `POST /api/sessions/clear-all` | 清空全部会话（危险） | 结果 |

**待发送队列 `pending`**（会话运行中排队/steer 的消息）：

| 方法 & 路径 | 说明 |
|---|---|
| `GET /api/sessions/{id}/pending` | `{pending: PendingInput[], autoDrain: bool}` |
| `PATCH /api/sessions/{id}/pending/{pid}` | 请求体 `{text}` 编辑待发送内容（返回 `{ok, pending}`） |
| `DELETE /api/sessions/{id}/pending/{pid}` | 删除一条待发送（返回 `{ok, pending}`） |
| `POST /api/sessions/{id}/pending/{pid}/reorder` | 请求体 `{beforeId?: string}`，调整顺序 |
| `POST /api/sessions/{id}/pending/{pid}/send` | 立即发送该条 |
| `POST /api/sessions/{id}/pending/{pid}/lock` / `unlock` | 编辑锁（避免 turn 结束时被自动消费） |
| `POST /api/sessions/{id}/pending/clear` | 清空待发送队列，返回 `{ok, cleared}` |
| `POST /api/sessions/{id}/pending/auto-drain` | 设置 `{autoDrain: bool}` 自动排空开关 |

**计划 / 目标**：

| 方法 & 路径 | 说明 |
|---|---|
| `GET /api/sessions/{id}/plan` | 获取 `{plan}` |
| `POST /api/sessions/{id}/plan/approve` | 批准当前待审计划 |
| `POST /api/sessions/{id}/plan/changes` | 提交修改意见（拒绝并要求改） |
| `POST /api/sessions/{id}/plan/exit` | 退出计划模式 |
| `GET /api/sessions/{id}/goal` | 读取目标状态 |
| `POST /api/sessions/{id}/goal` | 设置目标（`objective`，启动自动循环推进） |

**检查点 / 回退**（Git 式文件快照）：

| 方法 & 路径 | 请求 | 说明 |
|---|---|---|
| `GET /api/sessions/{id}/checkpoints` | — | 检查点列表 |
| `GET /api/sessions/{id}/checkpoint-diff?checkpoint=` | — | 某检查点相对当前/父级的 diff |
| `POST /api/sessions/{id}/rewind` | `{checkpoint, ...}` | 回退会话与文件到检查点（按前端确认弹窗后调用） |

### 4.2 配置、供应商、模型

| 方法 & 路径 | 说明 |
|---|---|
| `GET /api/config` | 返回完整 `Config`（TOML 字段名，snake_case）。所有 API Key 打码：provider 的 `key` 返回掩码并附 `hasKey`；`search_key`/`anysearch_key` 同理附 `hasSearchKey`/`hasAnySearchKey`；`voice`、`mcp_servers` 的 env/headers 也打码 |
| `PATCH /api/config` | 部分合并配置并立即落盘。**带 `…`/`•` 的掩码 Key 不会覆盖真值**；空字符串不会覆盖 provider key（要清空用特定字段/删除标记）。先 `refresh_from_disk()` 再合并，避免覆盖其它进程的修改 |
| `POST /api/profiles/apply` | `{id}`：套用命名 Profile 的 `model/permission_mode/thinking_level` |
| `GET /api/providers` | 供应商列表/状态（供模型设置页） |
| `POST /api/providers/test` | `{provider_id, model?}` 或 `{provider_id}`；返回 `{ok, latency_ms, message, models: string[]}` |
| `GET /api/providers/{id}/models` | 拉取供应商上游模型目录（`opencode-free` 用于合并模型） |
| `GET /api/models` | 可用模型：`{models:[{value:"provider/model", label, provider, context, vision, thinking, levels}], current}` |
| `GET /api/config/builtin-prompt` | 读取内置系统提示词模板（可编辑/恢复默认） |

**配置修改 / 删除规则**：

- 顶层字段直接覆盖；对象递归合并（`merge_config`）；数组一般整表替换。
- 删除供应商：`PATCH /api/config` → `{ "providers": [{"id":"p_xxx","deleted":true}] }`。
- 删除某模型：`{ "providers": [{"id":"p_xxx","models":[{"id":"m_xxx","deleted":true}]}] }`。
- 其它数组型配置（`profiles`、`hooks`、`injections`、`mcp_servers`、`workspaces` 等）按整表提交。
- 重要配置分组（来自 `Config`）：
  - 外观：`theme/font/size/ui_size/line_height/code_size/density/width/accent/speed/cd/blur/sf/anim/anim_off/blur_off/char_anim/tr_*`
  - 模型与 Agent：`model`, `permission_mode`, `thinking_level`, `compaction_enabled`, `compaction_pct`, `temperature`, `max_tokens`, `followup_mode`, `ask_auto_resolve`, `keep_awake`, `ctx_warn_pct`, `prompt` 相关（`system_prompt`, `system_prompt_raw`, `injections`, `builtin_template`, `user_nickname`, `assistant_name`, `locale`）
  - 搜索：`search_key`, `anysearch_key`, `search_pref`, `search_providers`
  - 工作区/模型供应商：`workspace`, `workspaces`, `providers`
  - 网络/隐私：`http_proxy`, `http_no_proxy`, `sandbox`, `bind_addr`, `allowed_hosts`, `model_io_log`
  - 交互：`enter_mode`, `notify`, `notify_sound`, `auto_archive_days`, `code_line_numbers`, `code_wrap`, `stream`, `think`, `side`
  - 浏览器/接管/桌面：`browser_headless`, `link_target`, `desktop_takeover_allowed`
  - 其它：`voice`, `mcp_servers`, `plugins` 等

**供应商 `ProviderConfig` 关键字段**：

```json
{
  "id": "deepseek",
  "name": "DeepSeek",
  "color": "#4d6bfe",
  "icon": "D",
  "enabled": true,
  "base_url": "https://api.deepseek.com",
  "api": "anthropic",
  "key": "sk-...",
  "models": [
    {
      "id": "deepseek-chat",
      "name": "DeepSeek Chat",
      "context": 128000,
      "max_output": 8192,
      "vision": false,
      "thinking": false,
      "tools": true,
      "structured": false,
      "native_search": false,
      "enabled": true,
      "levels": ["low", "medium", "high"],
      "mapping": ""
    }
  ]
}
```

- `api` 取值：`anthropic` / `openai` / `responses` / `opencode-free`。
- 模型开关：`PATCH /api/config` → `{providers:[{id, models:[{id, enabled:false}]}]}`。
- 重命名：`{providers:[{id, name, icon?}]}`。

### 4.3 权限规则与全局挂起

| 方法 & 路径 | 说明 |
|---|---|
| `GET /api/permissions` | `{allow:[], deny:[], ask:[]}`，规则 `{tool, path, action, exact}`；`exact:true` 按字面量等值匹配，否则 glob |
| `POST /api/permissions` | 覆盖写入规则（响应 `{ok:true}`） |
| `GET /api/pending` | 当前所有挂起权限请求 `{permissions:[{id, sessionId?, callId, tool, path, risk, reason, diffPreview, ...}]}`；`id` 即事件里的 `callId` |
| `POST /api/permission` | `{call_id, decision:"once"|"always"|"deny"}` → `{resolved:bool}` |
| `POST /api/answer` | `{call_id, answer}` → `{answered:bool}` |

权限模式：

- `ask`：敏感工具逐次询问（弹 `permission.request`）；
- `ws`：工作区内写入自动允许，越界/危险操作询问；
- `full`：完全访问，不再确认（用户明确授权时）。

### 4.4 上传与附件

`POST /api/attachments?name=<urlencoded文件名>`

- **请求体是文件原始字节，不是 multipart/form-data**；Content-Type 可任意（前端 `fetch` 直接传 `File`/`Blob`）。
- 限制 20 MB，超限 413。
- 响应：

```json
{
  "path": "C:\\Users\\Admin\\.parable\\uploads\\1767229200000-a.png",
  "kind": "image",
  "name": "a.png",
  "size": 12345
}
```

- 把返回的 `path/name/size` 放入 `/api/chat` 的 `attachments[]` 或队列消息。
- 图片回显可用 `GET /api/img-proxy?url=...`（带 token header 调用）或 `/fs/raw?path=...`。
- `POST /api/fs/save-image`：保存图片上传（截图粘贴等）。

### 4.5 工作区 / 文件系统

**工作区配置**：

| 方法 & 路径 | 请求 | 说明 |
|---|---|---|
| `GET /api/workspaces` | — | `{workspaces:[], current}` |
| `POST /api/workspaces/add` | `{path}` | 校验目录存在，加入并设为当前 |
| `POST /api/workspaces/select` | `{path}`（空串=不在项目） | 切换当前工作区 |
| `POST /api/workspaces/remove` | `{path}` | 移除；若为当前项则置空 |

**文件浏览/搜索**：

| 方法 & 路径 | 查询参数 / 说明 | 响应要点 |
|---|---|---|
| `GET /api/fs/tree?path=<dir>` | 列当前工作区某个目录（空串=工作区根） | `{entries:[{name,path,is_dir,size,...}]}` |
| `GET /api/fs/file?path=&offset=1&limit=500&root=` | 按行读取文本文件（`limit` 默认 500；`root` 可指定允许的根目录） | `{file:{path,name,size,text,total_lines,binary,image?,...}}`；图片时 `file.image` 为 MIME 字符串 |
| `GET /api/fs/search?q=` | **按文件名/路径搜索当前工作区**（不是全文内容搜索） | `{matches:[{path,is_dir,...}]}` |
| `GET /api/fs/raw?path=&root=` | 图片原始字节流（仅允许识别的图片 MIME，带 `nosniff`/`no-store`）；**需 `X-Parable-Token` 头，不接受 query token** | binary；前端用 fetch + blob URL 展示 |
| `GET /api/fs/download?path=&root=` | 以附件下载图片/文件（`Content-Disposition: attachment`） | binary |
| `GET /api/fs/browse/roots` | 盘符/主目录入口 | `{roots:[...]}` |
| `GET /api/fs/browse?path=` | 选工作区用的目录浏览器（空/`~` = 家目录） | `{current, entries:[...]}` |
| `POST /api/fs/pick-folder?parent=<hwnd>` | 调系统原生文件夹选择器；取消返回 `{path:null}` | `{path}`；无桌面壳时 `{path:null, unsupported:true}` |
| `GET /api/fs/pick-folder/available` | 原生选择器是否可用 | `{available}` |

**系统文件操作**（有工作区路径白名单）：

| 方法 & 路径 | 请求 | 说明 |
|---|---|---|
| `POST /api/files/reveal` | `{path}` | 资源管理器定位到文件（只允许工作区/上传目录内） |
| `POST /api/files/open` | `{path}` | 用系统默认应用打开 |
| `POST /api/open-external` | `{url}` | 系统默认浏览器打开外链 |
| `POST /api/service/open` | `{service}` | 打开本地服务/配置页（如打开配置文件夹） |

### 4.6 Git

所有接口都接受 `workspace`（可选，缺省当前工作区）或在当前工作区执行；请求/响应字段多为 `path(s)`、`repo`。

| 方法 & 路径 | 说明 |
|---|---|
| `GET /api/git/status` | 仓库状态：当前分支、ahead/behind、staged/unstaged/untracked、冲突、operation 状态（merge/rebase 等） |
| `POST /api/git/init` | 初始化仓库 |
| `GET /api/git/diff?path=&staged=1&scope=...` | 单文件/全部 diff（可传 `old`/`new` 或 scope 支持历史/提交） |
| `GET /api/git/log?limit=&path=` | 提交历史 |
| `GET /api/git/show?rev=` | 某提交详情 + 文件改动 |
| `GET /api/git/blame?path=` | 逐行归属 |
| `GET /api/git/branches` / `remotes` / `tags` / `stash` / `worktrees` | 对应列表 |
| `POST /api/git/stage` / `unstage` / `discard` | `{paths: [...]}` |
| `POST /api/git/stage-all` / `unstage-all` / `discard-all` | 批量操作 |
| `POST /api/git/hunk` | 逐 hunk 暂存/取消/丢弃：`{path, hunk?, staged?, ...}`（按前端传入的 hunk 补丁执行） |
| `POST /api/git/commit` | `{message, amend?, ...}`，可选只提交部分文件 |
| `POST /api/git/branch/create` / `switch` / `delete` | `{name, ...}` |
| `POST /api/git/merge` / `rebase` / `cherry-pick` | 分支/提交操作 |
| `POST /api/git/operation/continue` / `abort` | 冲突解决后继续/中止当前操作 |
| `POST /api/git/resolve` | 标记冲突文件已解决（`{paths}`/`{path}`） |
| `POST /api/git/remote/add` / `remove` / `set-url` | 远端管理 |
| `POST /api/git/fetch` / `pull` / `push` | 网络同步（注意可能耗时，需 loading + 错误展示） |
| `POST /api/git/tag/create` / `delete` | 标签 |
| `POST /api/git/stash/push` / `apply` / `pop` / `drop` | stash 管理 |
| `POST /api/git/worktree/add` / `remove` | worktree 管理 |

> 逐 hunk 的精确字段在 `crates/harness/src/server/routes/git.rs` 顶部请求结构体中；前端实现暂存/丢弃 UI 时直接对照该文件。

### 4.7 终端

| 方法 & 路径 | 请求 | 说明 |
|---|---|---|
| `POST /api/term/exec` | `{command, cwd?, timeoutMs?}` | 同步执行短命令，返回 `{ok, exit, output, ...}` |
| `POST /api/term/start` | `{command, cwd?, ...}` | 启动后台任务（非阻塞），返回 `{job:{id,status:"running",command,cwd,startedAt,...}}`；`cwd` 越界 400 |
| `GET /api/term/list` | — | `{jobs:[Job], running:number}`；Job 含 `id/command/cwd/status("running"\|"exited")/exit/output/...` |
| `POST /api/term/kill` | `{id}` | 杀死任务 |
| `POST /api/term/clear` | `{}` | 清空已结束任务 |

- 后台任务进度同时通过全局 SSE `term.start` / `term.end` 广播；`tool.progress` 给 shell 工具的流式输出。
- UI 的“后台终端”面板应调 `/api/term/list` 初始化，然后用 `term.*` 事件增量更新。

### 4.8 内置浏览器

| 方法 & 路径 | 请求 | 说明 |
|---|---|---|
| `GET /api/browser/state` | — | 当前页面状态 + 实况截图（侧栏视图；字段以 `browser.rs`/`computer.rs` 输出为准） |
| `POST /api/browser/active` | `{active: bool}` 或 `{}` | 设置活动页/选中浏览器标签 |
| `GET /api/browser/meta` | — | 轻量元信息（标签、URL、标题、是否运行） |
| `GET /api/browser/text` | — | 当前页面可读文本 |
| `POST /api/browser/navigate` | `{url}` | 导航到 URL |
| `POST /api/browser/scroll` | `{dx, dy}` | 滚动 |
| `POST /api/browser/input` | `{text, ...}` / 键盘输入 | 输入文本/按键 |
| `POST /api/browser/viewport` | `{width, height, ...}` | 调整视口 |
| `POST /api/browser/stop` / `restart` | — | 停止/重启浏览器 |
| `POST /api/browser/back` / `forward` / `reload` | — | 历史导航 |
| `POST /api/browser/click` | `{x, y, ...}`（页面坐标） | 点击 |
| `GET /api/browser/cookies/sources` | — | 可导入 Cookie 的浏览器源 |
| `POST /api/browser/cookies/import` / `paste` / `clear` | `{source}` / `{text}` / — | Cookie 导入、粘贴、清理 |
| `GET /api/browser-boot` | — | 浏览器启动参数/初始页面信息 |

### 4.9 子智能体、团队、思维导图

| 方法 & 路径 | 请求 / 说明 |
|---|---|
| `GET /api/agents` | 子智能体运行列表/状态（嵌套树） |
| `POST /api/agents/{id}/interrupt` | 中断指定子智能体 |
| `POST /api/agents/{id}/say` | `{text}` 向子智能体发送消息：运行中=steer 注入；已收尾=在其子会话续开新轮 |
| `GET /api/agents/defs` | 智能体库定义列表（scope/id/name/description/...） |
| `POST /api/agents/defs` | 新建/保存智能体库定义 |
| `DELETE /api/agents/defs/{scope}/{id}` | 删除定义 |
| `POST /api/agents/defs/run` | 运行某个定义（作为子智能体/团队节点） |
| `POST /api/agents/defs/{scope}/{id}/enabled` | 启用/禁用定义 |
| `GET /api/team` | 团队状态：是否启用、根节点、成员、任务板 |
| `POST /api/team/mode` | `{enabled}`，广播 `team.mode` |
| `POST /api/team/tasks` | 新建团队任务（`{subject, description?, owner? ...}`） |
| `PATCH /api/team/tasks/{id}` | 更新任务状态/负责人/描述等，广播 `team.task` |
| `GET /api/team-outline` | 全局团队大纲（不依赖会话的多级队伍树 + 引用智能体库成员） |
| `PUT /api/team-outline` | 整表写入全局团队大纲 |
| `GET /api/mindmaps` | 思维导图列表 |
| `POST /api/mindmaps` | 新建思维导图 |
| `GET /api/mindmaps/{id}` | 读取单个思维导图 |
| `PATCH /api/mindmaps/{id}` / `DELETE /api/mindmaps/{id}` | 更新元信息 / 删除 |
| `POST /api/mindmaps/from-team` | 从团队结构生成思维导图 |
| `POST /api/mindmaps/{id}/ops` | 应用一组节点增删改/移动操作（`{ops:[...]}`），支持原子应用 |
| `POST /api/mindmaps/{id}/undo` / `redo` | 撤销/重做 |
| `POST /api/mindmaps/{id}/duplicate` | 复制 |
| `POST /api/mindmaps/{id}/ai` | AI 编辑思维导图 |

### 4.10 Skill / 记忆 / MCP / 插件 / 定时任务

| 方法 & 路径 | 说明 |
|---|---|
| `GET /api/skills` | 已安装 Skill 列表（scope、启用状态、描述） |
| `POST /api/skills` | 新建/保存 Skill |
| `GET /api/skills/{scope}/{id}` | 读取 Skill 详情（含 SKILL.md 内容） |
| `DELETE /api/skills/{scope}/{id}` | 删除 Skill |
| `POST /api/skills/{scope}/{id}/enabled` | `{enabled}` 切换启用 |
| `POST /api/skills/import` | 导入 Skill（仓库地址 / 本地 zip / 本地文件夹） |
| `POST /api/skills/pick-zip` | 弹出文件选择器选 zip 并导入 |
| `GET /api/skills/hub/search?q=` / `detail?id=` / `installed?check=1` | SkillHub / ClawHub 搜索、详情、已安装检查 |
| `POST /api/skills/hub/install` / `update` / `uninstall` | 市场安装/更新/卸载 |
| `GET /api/memory` | 列出长期记忆（偏好/任务记录/每日记忆） |
| `POST /api/memory` | 新增/保存记忆条目 |
| `DELETE /api/memory` | 清空全部记忆 |
| `PATCH /api/memory/{id}` / `DELETE /api/memory/{id}` | 更新/停用、删除单个记忆项 |
| `GET /api/mcp` | MCP 服务器状态（配置、连接状态、工具数量、错误） |
| `POST /api/mcp` | 保存 MCP 配置（整表，敏感值同样打码） |
| `POST /api/mcp/connect` | 连接/重连指定 MCP 服务器（`{id}` 或全部） |
| `GET /api/plugins` | 插件列表 |
| `POST /api/plugins/{id}/toggle` | 启用/禁用插件 |
| `GET /api/plugins/{id}/settings` / `POST` | 读取 / 写入插件声明的设置项（存 `<plugin>/settings.json`） |
| `DELETE /api/plugins/{id}` | 删除插件 |
| `GET /api/schedule` / `POST /api/schedule` | 定时任务列表 / 新建任务 |
| `GET /api/schedule/{id}` / `PATCH` / `DELETE` | 单个任务查询 / 编辑 / 删除 |
| `POST /api/schedule/{id}/run` | 立即运行一次 |
| `GET /api/schedule/runs` | 运行记录（含退出码与输出摘要） |

### 4.11 系统 / 语音 / 配对

| 方法 & 路径 | 说明 |
|---|---|
| `GET /api/health`（亦可 `GET /health`） | `{ok:true, uptimeMs}` 不鉴权 |
| `GET /api/status` | `{version, uptimeMs, model, permissionMode, thinkingLevel, workspace}` |
| `GET /api/environment` | 环境面板快照：主机名/系统/架构/版本/pid/workspace/home/模型/上下文占用/沙箱/回退链 |
| `GET /api/telemetry` | 当前运行轮耗时、tps、模型/工具耗时等 |
| `GET /api/usage` | token 用量汇总（账户级/按日/按模型，按源码返回结构渲染） |
| `GET /api/tools` | `{tools: ToolSpec[], ...}`，ToolSpec 含 `name/description/input_schema/enabled/source` 等 |
| `GET /api/pairing` | 当前配对信息（host/port/qr 等） |
| `POST /api/pairing/public-url` | 设置公网访问 URL |
| `GET /api/voice/status` | 语音输入安装/模型状态 |
| `POST /api/voice/install` | 安装语音组件 |
| `POST /api/voice/transcribe` | 上传音频转写（请求体按 `voice.rs`） |
| `POST /api/shutdown` | 请求关闭后端（仅本地壳退出用） |
| `GET /`、`/index.html`、`/overlay`、`/overlay/*.webm`、`/mm/{file}`、`/pkg/{file}` | 静态/前端资源与桌面覆盖层（非 `/api` 前缀） |

---

## 5. 重写前端的实现建议

### 5.1 状态分层

建议至少拆成：

1. **服务器状态**：`/api/status`、`/api/config`、`/api/models`、`/api/tools`、`/api/workspaces`（变更后重新拉取）。
2. **会话列表**：`/api/sessions`，收到 `session.start` / `session.archived` 时增量更新或限流刷新。
3. **当前会话**：`messages[]`（服务端事实）+ `stream`（临时流式缓冲）+ `pending[]` + `plan` + `goal` + `permissions[]`。
4. **全局事件**：单一 SSE 连接（建议不按 session 过滤，便于侧聊/团队/后台任务/终端事件统一收口），按 `sessionId` 路由；若按会话过滤，注意全局 `sessionId=""` 事件仍会到达。

### 5.2 流式渲染与落库对齐

- `text.delta` / `reasoning.delta` 只写临时 `stream` 缓冲；`text.done` 提供该步最终文本。
- `tool.call` 立即用 `callId` 建立工具卡片；`tool.result` 按 `callId` 回填 `display`。
- `step.persisted(role="assistant")` 表示服务端已把该步（通常含工具调用/文本）写入会话文件：
  - 简单做法：收到 `step.persisted` 后重新拉 `GET /api/sessions/{id}/messages?ui=1&limit=...` 并以服务端为准；
  - 更顺滑做法：保留本地消息，等 `turn.end` 或空闲时再同步一次，避免每次工具调用都整页重拉大 JSON。
- `turn.end` 清理运行态、把 `usage/ms/stopReason` 记到该轮。
- 为防 UI 漏事件：`hello`/`events.lost`/页面 focus 时做 `/turn/running` 自愈；`events.lost` 必拉一次 `messages?ui=1`。

### 5.3 乐观发送

1. 发送前生成 `rpcId`，本地先画用户气泡（状态 sending）。
2. `POST /api/chat` 带 `rpc_id`。
3. 收到落库消息（`step.persisted(role="user")` 后拉消息或刷新列表）里带相同 `rpcId` 时移除乐观气泡，以服务端消息为准。
4. 若返回 `queued:true`，不要把气泡留在主消息流，显示在输入框上方的待发送队列（`pending[]`），等 `queue.started` / `pending.changed` 后再转为正式消息。
5. 失败（409/网络）恢复输入框内容并展示 `error`。

### 5.4 运行中再次发送

- 根据配置 `followup_mode` 或 UI 切换决定 `delivery`：`queue` 或 `steer`。
- `steer` 失败可能回退为排队：响应/事件里看 `fallbackReason`、`steer.fallback`。
- 队列 UI 支持重排（`beforeId`）、立即发送、编辑锁、删除，全部以 `pending.changed` 全量列表为准。

### 5.5 权限 / 提问 / 接管弹窗

- 权限：`permission.request` 入队，展示工具、路径、风险等级和 diff 预览；用户选择后 `POST /api/permission`。`permission.resolved` 用 `id`（= `callId`）移除。
- 断线重连：`GET /api/pending` 恢复所有挂起权限（`id` 即 `callId`）。
- 提问：`question` 弹选项（自由文本也可）；`POST /api/answer`。若配置开启 `ask_auto_resolve`，120s 无响应自动选首项并广播 `question.resolved`。
- 桌面接管：`takeover.request` 弹授权框 → `POST /api/takeover`；执行过程用 `takeover.step` 显示步骤条，`takeover.active` 控制遮罩高亮，`takeover.ended` 按 `graceMs` 渐隐。`GET /api/takeover/state` 重连恢复。

### 5.6 附件

- 拖拽/粘贴文件：直接 `POST /api/attachments?name=...`，body 传二进制（≤20MB）。
- 图片可用本地 `URL.createObjectURL` 预览；发送给 `/api/chat` 的只有 `path` 等元数据。
- 历史消息中 `parts.User` 的 `File` 项就是附件；`Image` 内嵌 base64 只在不带 `ui=1` 的完整数据里出现，UI 重放用 `displays` 或 `File.path`。

### 5.7 工具卡片渲染

- 先请求 `/api/tools` 拿 `ToolSpec` 字典，再结合 `display.kind` 选择组件：
  - `read`/`code` → 代码高亮；`diff` → 双栏/统一 diff；
  - `shell`/`term` → 终端卡片（结合 `tool.progress` 流式追加）；
  - `web` → 搜索结果列表/链接卡片；
  - `image` → 图片预览；
  - `question` → 问答结果；
  - `subagent` → 子智能体卡片，可展开日志/结果；
  - `plan` → 计划审阅面板。
- 折叠态展示 `title`（服务端通常已生成带摘要的标题，如 `Read file · 214 lines`），展开显示 `display` 或 `output`。
- 工具调用/结果要与助手文本交错显示：按消息 parts 顺序渲染；同一步的 `displays` 数组与工具出现顺序对应。

### 5.8 配置页与模型设置

- 先 `GET /api/config` 拿完整配置，所有输入即时写入本地草稿，再防抖（约 500ms）`PATCH /api/config` 局部字段。
- API Key 输入框显示打码值/空占位；用户未修改时不发送该字段；发送的掩码值也不会覆盖真值。
- 删除供应商/模型用 `deleted:true` 标记（见 4.2），不要直接整表覆盖。
- 修改完 `model` / `permission_mode` / `thinking_level` 后，可刷新 `/api/status` 与 `/api/models`；`/api/models` 的 `levels` 决定思考档位下拉。
- 供应商测试连接 `POST /api/providers/test`：`{provider_id}` 整体测；带 `model` 测单个模型；响应有 `latency_ms/message/models`，可用于“测试连接”按钮与自动补全模型列表。

### 5.9 文件 / Git 面板

- 文件树用 `/api/fs/tree`，切换目录或保存后刷新；不要每次事件都全量拉目录。
- 编辑器打开文件 `/api/fs/file`；保存可走通用写文件工具或后续新增的保存接口（以当前源码路由为准）。
- Git 状态轮询/操作后在以下时机刷新：文件工具 `tool.result`（`write/edit`）完成、切换工作区、窗口重新聚焦、手动刷新按钮。可监听 `git.updated` 类事件（若源码发布）或轻度轮询 `GET /api/git/status`。
- Git 网络操作（push/pull/fetch）和 merge/rebase 可能弹出凭证或耗时较长，前端要提供 loading、超时处理和错误原文展示。

### 5.10 常见坑

1. **不要用 `Authorization` 头**；只认 `X-Parable-Token` 或 `?token=`。
2. **SSE 没有 `event:` 与 `id:`**；必须用 JSON 里的 `type` 分发、自己记 `seq` 并在重连时传 `?since=`。
3. **`/api/sessions/{id}/messages` 默认返回全量重数据**；界面一律加 `?ui=1`，长会话加 `limit`。
4. **`parts` 是对象 `{User:[...]}` / `{Assistant:[...]}`**，不是平铺数组。
5. **工具结果与工具调用是两条消息**，要按 `tool_use.id` ↔ `tool_result.id` 配对或在流式阶段按 `callId` 关联。
6. **`permission.resolved.id` 是 `callId`**，而 `/api/pending` 返回字段 `id` 也对应它。
7. **`turn.end` 可能缺 `usage/ttftMs`**（错误/崩溃路径），解析要可选。
8. **`error` 事件有 `fatal` 字段**；`fatal=false` 可能只是单步重试提示，不一定结束回合。
9. **不要假定 1 个 SSE 连接只属于一个会话**；`sessionId=""` 的全局事件（终端、定时任务、接管状态等）也会混入。
10. **路径含 Windows 反斜杠/中文**：JSON 中正确转义即可；发送 cwd 给 `/api/term/*` 时必须在工作区或允许目录内，否则 400。
11. **`/api/fs/raw`、`/api/fs/download`、`/api/img-proxy`、`/api/takeover/state` 等少数 handler 内部只认请求头 token**，不接受 `?token=`；且 `<img src>` 不能带自定义 header，所以图片预览要用 `fetch` 带 `X-Parable-Token` 取 blob 后再 `URL.createObjectURL`（现有前端就是这么做的）。
12. **`/api/fs/search` 只按文件名搜索工作区**，不是全文搜索；会话消息全文搜索用 `/api/search/messages?q=`（限制最近 180 天/前 40 条，视实现）。
13. **`/api/fs/file` 是行式读取**：`offset` 起始行 1、`limit` 默认 500；HTML 大文件前端可把 `limit` 调到更大并配合 `root` 参数限定允许目录。
14. **删除/归档/清空等危险操作**：后端不弹确认框，确认 UX 由前端负责。
15. **多个前端共享同一配置/会话目录**：`PATCH /api/config` 会 `refresh_from_disk()`；你前端本地缓存也需要在窗口重新聚焦或收到相关事件时刷新。

---

## 6. 最小可运行客户端示例（TypeScript）

```ts
type EventFrame = {
  type: string;
  sessionId: string;
  seq: number;
  ts: number;
  [k: string]: unknown;
};

class ParableClient {
  constructor(private base: string, private token: string) {}

  private headers(json = true): Record<string, string> {
    return {
      "X-Parable-Token": this.token,
      ...(json ? { "Content-Type": "application/json" } : {}),
    };
  }

  async get<T>(path: string): Promise<T> {
    const r = await fetch(this.base + path, { headers: this.headers(false) });
    if (!r.ok) throw new Error((await r.json().catch(() => ({}))).error ?? r.statusText);
    return r.json();
  }

  async post<T>(path: string, body: unknown): Promise<T> {
    const r = await fetch(this.base + path, {
      method: "POST",
      headers: this.headers(),
      body: JSON.stringify(body),
    });
    if (!r.ok) throw new Error((await r.json().catch(() => ({}))).error ?? r.statusText);
    return r.json();
  }

  subscribe(onEvent: (ev: EventFrame) => void, onResync: () => void) {
    let maxSeq = 0;
    const connect = () => {
      // 同源也可用 EventSource；如果内核不支持自定义 header，用 query token。
      const url = `${this.base}/api/events?token=${encodeURIComponent(this.token)}&since=${maxSeq}`;
      const es = new EventSource(url);
      es.onmessage = (m) => {
        const ev = JSON.parse(m.data) as EventFrame;
        if (ev.type === "events.lost") {
          onResync();
          return;
        }
        if (ev.seq > 0) {
          if (ev.seq <= maxSeq) return; // 去重
          maxSeq = ev.seq;
        }
        if (ev.type === "hello") {
          onResync(); // 握手后按需核对 running/messages/pending
          return;
        }
        onEvent(ev);
      };
      es.onerror = () => {
        es.close();
        setTimeout(connect, 1500); // 重连会带 since=maxSeq 续传
      };
    };
    connect();
  }
}
```

### 核心调用示例

```ts
const api = new ParableClient("http://127.0.0.1:7789", window.__PARABLE_TOKEN);

// 发送消息
const { sessionId, turnId } = await api.post<{ sessionId: string; turnId: string }>(
  "/api/chat",
  {
    session_id: activeSessionId ?? "",
    text: "你好",
    model: "",
    permission_mode: "ws",
    rpc_id: crypto.randomUUID(),
  }
);

// 审批权限
await api.post("/api/permission", { call_id: callId, decision: "once" });

// 回答 ask_user
await api.post("/api/answer", { call_id: callId, answer: "选项 A" });

// 上传附件
const file = new File([bytes], "shot.png", { type: "image/png" });
const up = await fetch(
  `${base}/api/attachments?name=${encodeURIComponent(file.name)}`,
  { method: "POST", headers: { "X-Parable-Token": token }, body: file }
).then((r) => r.json());
// up = { path, kind, name, size }
```

---

## 7. 建议的前端目录划分

```text
src/
  api/            # 所有 REST 封装（client.ts, sessions.ts, config.ts, files.ts, git.ts...）
  events/         # SSE 连接、seq 去重、重连、events.lost 重同步
  store/          # 全局状态（sessions, currentSession, streaming, pending, permissions, config）
  features/
    chat/         # 消息列表、输入框、附件、流式文本、工具卡片
    settings/     # 通用/模型/提示词/权限/浏览器/语音/关于
    files/        # 文件树、预览、搜索
    git/          # 状态、diff、提交、分支、历史、冲突
    team/         # 团队结构、任务板、子智能体
    mindmap/      # 思维导图（如需要）
    browser/      # 内置浏览器侧栏（截图流 + 控制）
    terminal/     # 后台终端
  components/     # 图标、弹窗、toast、确认框、代码高亮、diff 组件
```

推荐把 SSE 事件做成单一 reducer：所有实时状态只经过 `applyEvent(state, event)` 更新；REST 拉取负责初始化与丢失恢复。这样重写 UI 层（React/Vue/Svelte/原生）时，**后端协议层可以完全复用，不依赖具体 UI 框架**。

---

## 8. 源码索引（对接时最常查的文件）

| 文件 | 内容 |
|---|---|
| `crates/harness/src/server.rs` | 路由注册、鉴权/Host/Origin 中间件、SSE 实现、大部分 handler 入口 |
| `crates/harness/src/server/routes/*.rs` | 分组 handler 与请求/响应结构：`chat.rs` `sessions.rs` `config.rs` `files.rs` `system.rs` `git.rs` `browser.rs` `agents.rs` 等 |
| `crates/harness/src/agent.rs` | 回合执行、事件发布、权限/提问/压缩/目标/模型重试/回退 |
| `crates/harness/src/session.rs` | `Session` / `SessionMeta` / `StoredMessage` / 压缩归档 / turn stats |
| `crates/harness/src/provider/mod.rs` | `Msg` / `UserPart` / `AsstPart` / `Usage` / `TestReport` |
| `crates/harness/src/tools/mod.rs` | 工具定义、`DisplayKind`、`to_payload()`、ask_user、plan |
| `crates/harness/src/config.rs` | `Config` / `ProviderConfig` / 模型字段 / 默认值 |
| `crates/harness/src/permission.rs` | 权限规则、审批事件 |
| `crates/harness/src/event.rs` | 事件信封、环形回放、全局 `seq` |
| `crates/harness/src/term.rs` | 终端任务与 `term.*` 事件 |
| `crates/harness/src/wsfs.rs` / `git.rs` | 文件系统与 Git 的数据结构 |
| `crates/app/src/main.rs` | 桌面壳启动服务、注入 token、加载 WebView |

> 这份指南覆盖主链路与常用接口；极少数细粒度请求字段（例如逐 hunk、思维导图 ops、团队任务扩展字段、语音转写 body）以对应源码 handler 的 `Deserialize` 结构体为最终准绳。
