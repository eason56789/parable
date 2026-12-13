# 插件能力对照：dsh 能改什么，Parable 现在能改什么

这份文档回答一个问题：**dsh（DeepSeek Harness）的插件可以对宿主做哪些修改，Parable 对应实现了哪些。**
一行一个能力点，第三列是现状，第四列是差异与原因。改插件系统前先读这张表，
不要在「声明式」与「代码式」之间来回摇摆——Parable 的取舍是固定的（见文末）。

## 一、能力矩阵

| # | dsh 插件能力 | Parable 现状 | 说明 |
|---|---|---|---|
| 1 | 注册工具（`defineTool`，带 JSON Schema） | ✅ 已支持 | `plugin.json` 的 `tools[]`；参数以 `PARABLE_TOOL_ARGS` 传外部命令，支持 Python / PowerShell / Node 内联脚本，工具保存后热生效 |
| 2 | 注册斜杠命令（`ctx.commands.register`） | ✅ 已支持 | `commands[]`（`template` 里 `{{input}}` 取斜杠后的参数）；dsh 包只做静态声明提取，不执行 JS |
| 3 | 注入系统提示词段 | ✅ 已支持 | `prompt` 字段，启用时追加到 system prompt |
| 4 | 注入客户端样式（`<style>` 改观感） | ✅ 本轮新增 | `styles` 字段，宿主统一注入为 `<style data-plugin="<id>">`，停用/删除按 `data-plugin` 精确摘除 |
| 5 | 贡献设置页表单 | ◑ 声明式部分 | `settings[]`（`text/password/number/bool/select`）由宿主渲染表单，值写到 `<plugin>/settings.json`，接口 `GET/POST /api/plugins/{id}/settings`；**自定义渲染的面板不支持** |
| 6 | 贡献自定义 UI 面板 / 右侧栏 tab | ❌ 未实现 | 需要执行插件 JS 才能画界面，与「不执行第三方代码」的取舍冲突（见文末） |
| 7 | 贡献模型提供方（provider registry） | ❌ 未实现 | Parable 的 provider 是 Rust 侧编译期注册 + 配置驱动；插件无法新增协议实现 |
| 8 | 注册宿主的 RPC 端点 | ❌ 未实现 | dsh 插件可在宿主侧注册 RPC handler；Parable 插件只能通过外部命令（工具）回话，不碰 HTTP 面 |
| 9 | 订阅宿主事件 / 拦截请求（中间件） | ❌ 未实现 | 同上，需要一个可执行的沙箱运行时 |
| 10 | 注册后台任务 / 定时任务 | ◑ 间接 | 插件工具可以被模型或定时任务调用；插件自身不能注册调度条目（调度在 `schedule` 模块，只由用户/模型创建） |
| 11 | 持有自己的状态目录 | ✅ 已支持 | `<plugin>/settings.json`（声明式设置）+ 脚本可用 `PARABLE_TOOL_WORKSPACE`；插件目录本身可写 |
| 12 | 修改宿主既有行为（hook 生命周期） | ◑ 部分 | Parable 有配置级 hooks（`hooks`），插件不能注册 hook；插件能改的只有「提示词段 + 工具 + 命令 + CSS + 设置」 |
| 13 | 客户端 bundle 打补丁（改任意前端逻辑） | ❌ 未实现 | 刻意不支持：`web/index.html` 是单文件、无模块边界，跑插件 JS 等于把令牌与文件系统一起交出去 |
| 14 | 语言/主题包 | ◑ 部分 | 用 `styles` 可以改配色与排版；i18n 词条仍由宿主内置 |

图例：✅ 已实现（本轮可用） · ◑ 声明式部分可用 · ❌ 未实现

## 二、manifest 形态

`~/.parable/plugins/<id>/plugin.json`：

```json
{
  "name": "night-owl",
  "version": "1.0.0",
  "description": "深色偏暖的夜间配色 + 一个查天气的命令",
  "commands": [
    { "name": "weather", "description": "查天气", "template": "帮我查一下 {{input}} 的天气" }
  ],
  "tools": [
    {
      "name": "owl_ping",
      "description": "ping 一次",
      "parameters": { "type": "object", "properties": { "host": { "type": "string" } } },
      "language": "python",
      "code": "import os, json\nprint('pong', os.environ.get('PARABLE_TOOL_ARGS'))\n"
    }
  ],
  "prompt": "回答时优先给结论。",
  "styles": ".bub{--accent:#c98a4b}",
  "settings": [
    { "key": "city", "label": "默认城市", "kind": "text", "default": "佛山" },
    { "key": "unit", "label": "温度单位", "kind": "select", "options": ["C", "F"], "default": "C",
      "help": "只影响插件自己的工具输出" },
    { "key": "verbose", "label": "详细输出", "kind": "bool", "default": false }
  ]
}
```

要点：

- `keys` 只作用于该插件：`settings.json` 写在插件目录里，卸载即随目录删除。
- `styles` 是纯 CSS，宿主不会做选择器改写；写 `body{}` 这类全局选择器会污染整页，插件作者自负其责。
- 插件默认**不启用**：`~/.parable/plugins/enabled.json` 里显式登记后才生效（PL-05）。
- `tools[].script` 必须落在插件目录内，越界的工具在扫描阶段就被丢弃（PL-07）。

## 三、为什么不做「代码式插件」

dsh 插件是 Cordis 包，`apply(ctx)` 拿到的是宿主对象，能注册 UI、RPC、provider 甚至改别人的行为。
这套能力的代价是：插件与宿主同权限运行。Parable 的威胁模型不同——它是本地桌面应用，
进程里有 API Key、有文件系统写权限、有浏览器 Cookie 导入能力。所以这边的边界是：

1. **声明式优先**：能写进 JSON 的能力都支持（工具/命令/提示词/样式/设置）。
2. **代码只在子进程里跑**：插件要「做事」就走工具，脚本跑在受控子进程（清空继承环境、
   只回填白名单变量、120s 超时、整树击杀）。
3. **不碰 HTTP 与 UI 渲染**：插件无法注册路由、无法改前端逻辑——注入 CSS 是唯一的 UI 面。

如果将来要开「代码式插件」，前提是先有一个能约束权限的运行时（独立进程 + 能力令牌 +
只暴露 `ctx` 白名单），而不是把 `apply(ctx)` 直接放进宿主进程。

## 四、本轮改动清单

- `plugin.rs`：`PluginManifest` 增加 `styles` / `settings`；`Plugin` 回传 `styles`、
  `settings`（已归一化的 kind）与 `settings_values`（default 与已存值合并）；
  新增 `PluginStore::read_settings / write_settings`（原子写）。
- `server.rs` + `routes/automation.rs`：新增 `GET/POST /api/plugins/{id}/settings`，
  非存在插件一律 404（避免变成任意路径读）。
- `web/index.html`：`applyPluginStyles()` 启动时按启用状态注入/摘除样式；
  插件页渲染声明式设置表单（改完即存，一次提交整行避免逐键覆盖写丢）；
  插件行新增「注入样式 / 设置项 N」能力标签。
- `tools/mod.rs`：`plugin_create` 不允许模型写 `styles` / `settings`
  （模型往页面塞 CSS 没有正当场景，`..Default::default()` 保留空值）。
