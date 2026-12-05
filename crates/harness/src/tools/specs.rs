//! JSON Schemas handed to the model: one entry per built-in tool.
//!
//! Kept apart from dispatch so a tool's schema and its handler can be read
//! side by side in different files without one burying the other.

use super::*;

// ------------------------------------------------------------------ schema helpers

fn obj(props: Value, required: &[&str]) -> Value {
    json!({
        "type": "object",
        "properties": props,
        "required": required,
        "additionalProperties": false
    })
}

/// 工具卡摘要的「调用意图」字段说明。做法照 ZCode：模型在工具入参里写一句
/// 人话说明这一步要干什么，界面摘要行展示它——用户读的是这句话，而且常常
/// 看不到命令/参数本身，所以禁止复述命令文本、参数或文件路径。关键词概括
/// （toolDesc）只做模型没填时的兜底。
const DESC_PROMPT_BASH: &str = "One-line description of what this command does, in the language the user is speaking. The user reads this line in the interface and often never sees the command itself: say what it does in plain words, active voice - never echo the command text, its flags, or file paths. Keep simple commands to a few words (ls -> \"List files in current directory\", git status -> \"Show working tree status\"). Give piped or obscure commands enough context (find . -name \"*.tmp\" -exec rm {} \\; -> \"Find and delete all .tmp files recursively\").";
const DESC_PROMPT_READ: &str =
    "One-line description of what you are looking for and why, in the language the user is speaking. Do not restate the file path - it is shown separately.";
const DESC_PROMPT_WRITE: &str = "One-line description of what this write achieves and why, in the language the user is speaking. Do not restate the path or the content.";
const DESC_PROMPT_EDIT: &str = "One-line description of what this edit changes and why, in the language the user is speaking. Do not restate the path or the old/new text.";

fn str_prop(desc: &str) -> Value {
    json!({"type":"string","description": desc})
}

fn int_prop(desc: &str) -> Value {
    json!({"type":"integer","description": desc})
}

fn bool_prop(desc: &str) -> Value {
    json!({"type":"boolean","description": desc})
}

impl Registry {
    pub(super) fn build_specs(&self) -> Vec<crate::provider::ToolSpec> {
        use crate::provider::ToolSpec;
        let mut specs = vec![
            ToolSpec {
                name: "read_file".into(),
                description: "Read a file. Text files return numbered lines (use offset/limit for long files); image files (png/jpg/gif/webp/bmp) are detected by extension and returned as a picture you can look at directly.".into(),
                input_schema: obj(json!({
                    "path": str_prop("Absolute or workspace-relative file path"),
                    "offset": int_prop("1-based start line (optional, text files only)"),
                    "limit": int_prop("Max lines to return (optional, default 2000, text files only)"),
                    "description": str_prop(DESC_PROMPT_READ),
                }), &["path"]),
            },
            ToolSpec {
                name: "write_file".into(),
                description: "Create or overwrite a file with the given content. Creates parent directories.".into(),
                input_schema: obj(json!({
                    "path": str_prop("Absolute or workspace-relative file path"),
                    "content": str_prop("Full file content"),
                    "description": str_prop(DESC_PROMPT_WRITE),
                }), &["path", "content"]),
            },
            ToolSpec {
                name: "edit_file".into(),
                description: "Replace an exact substring in a file. old_string must appear exactly once unless replace_all is true.".into(),
                input_schema: obj(json!({
                    "path": str_prop("Absolute or workspace-relative file path"),
                    "old_string": str_prop("Exact text to find"),
                    "new_string": str_prop("Replacement text"),
                    "replace_all": bool_prop("Replace every occurrence (default false)"),
                    "description": str_prop(DESC_PROMPT_EDIT),
                }), &["path", "old_string", "new_string"]),
            },
            ToolSpec {
                name: "list_dir".into(),
                description: "List a directory (non-recursive) with file sizes and types.".into(),
                input_schema: obj(json!({
                    "path": str_prop("Directory path (defaults to workspace root)"),
                }), &[]),
            },
            ToolSpec {
                name: "glob".into(),
                description: "Find files matching a glob pattern, e.g. **/*.rs. Returns matching paths.".into(),
                input_schema: obj(json!({
                    "pattern": str_prop("Glob pattern"),
                    "path": str_prop("Directory to search in (defaults to workspace root)"),
                }), &["pattern"]),
            },
            ToolSpec {
                name: "grep".into(),
                description: "Search file contents with a regular expression. Returns file:line:content matches. Respects .gitignore.".into(),
                input_schema: obj(json!({
                    "pattern": str_prop("Regular expression"),
                    "path": str_prop("Directory to search (defaults to workspace root)"),
                    "glob": str_prop("Only search files matching this glob, e.g. **/*.rs"),
                    "ignore_case": bool_prop("Case-insensitive (default false)"),
                    "max_results": int_prop("Cap on matches (default 200)"),
                }), &["pattern"]),
            },
            ToolSpec {
                name: "bash".into(),
                description: "Run a shell command in the workspace and return stdout/stderr/exit code. Output is streamed and truncated if very long. Set `background: true` for long-running work (dev servers, watchers, multi-minute builds): the command keeps running after the turn and you get a job id back immediately.".into(),
                input_schema: obj(json!({
                    "command": str_prop("Command line to run"),
                    "cwd": str_prop("Working directory (defaults to workspace base)"),
                    "timeout_ms": int_prop("Timeout in milliseconds (default 120000)"),
                    "background": bool_prop("Run in the background and return a job id immediately (default false) — use for long-running processes"),
                    "description": str_prop(DESC_PROMPT_BASH),
                }), &["command"]),
            },
            ToolSpec {
                name: "background_list".into(),
                description: "List background jobs started with `bash(background:true)`: status (running/exited/killed), exit code, and the tail of their output. Pass `id` to inspect one job.".into(),
                input_schema: obj(json!({
                    "id": str_prop("Optional job id; omit to list every job"),
                }), &[]),
            },
            ToolSpec {
                name: "background_kill".into(),
                description: "Stop a background job and its whole process tree.".into(),
                input_schema: obj(json!({
                    "id": str_prop("Job id returned by bash(background:true)"),
                }), &["id"]),
            },
            ToolSpec {
                name: "todo_write".into(),
                description: "Create or update the task plan shown to the user. Use it to track multi-step work.".into(),
                input_schema: obj(json!({
                    "todos": {
                        "type":"array",
                        "items": obj(json!({
                            "id": str_prop("Stable id like \"1\""),
                            "content": str_prop("What to do"),
                            "status": str_prop("pending | in_progress | completed"),
                        }), &["id","content","status"])
                    }
                }), &["todos"]),
            },
            ToolSpec {
                name: "ask_user".into(),
                description: "Ask the user a question and wait for the answer. Use when you are blocked on a decision only the user can make. Provide 2-8 short options when the choice is bounded; the user can also type a custom answer.".into(),
                input_schema: obj(json!({
                    "question": str_prop("One clear question"),
                    "options": json!({"type":"array","items": str_prop("Suggested answer"),"description":"Optional suggested answers (2-8 short choices)"}),
                }), &["question"]),
            },
            ToolSpec {
                name: "settings_get".into(),
                description: "Read the app's live settings (theme, font size, permission mode, thinking level, notification prefs, compaction thresholds, work hours…). Returns the current values plus the list of keys you can change. Read-only.".into(),
                input_schema: obj(json!({
                    "keys": json!({"type":"array","items": str_prop("Setting key"), "description":"Optional subset of keys to read; omit for the common set"}),
                }), &[]),
            },
            ToolSpec {
                name: "settings_set".into(),
                description: "Change one or more app settings and apply them immediately (no restart, no confirmation dialog — the UI refreshes itself). Only the keys returned by settings_get are accepted; values are validated the same way the settings panel validates them, and an invalid value is rejected instead of silently clamped. Use when the user asks you to change how the app looks or behaves.".into(),
                input_schema: obj(json!({
                    "values": json!({"type":"object","description":"Map of setting key → new value","additionalProperties": true}),
                }), &["values"]),
            },
            ToolSpec {
                name: "list_models".into(),
                description: "List every model the user has configured (provider, model id, display name, context window, vision/thinking support, and which one is currently selected). Read-only. Use it when the user asks what models are available, wants to switch, or needs to know which model you are — then point them at Settings → Model to change it (you cannot switch models yourself).".into(),
                input_schema: obj(json!({}), &[]),
            },
            ToolSpec {
                name: "web_search".into(),
                description: if self.search_pref == "deepseek" {
                    "Search the web across several engines at once (Bing, Sogou, 360, DuckDuckGo, Baidu). FALLBACK ONLY — the user prefers deepseek_search; use that first and reach for this only when it errors or is unavailable.".into()
                } else if self.search_pref == "anysearch" {
                    "Search the web via the AnySearch aggregated API plus engine scraping (Bing, Baidu, 360, DuckDuckGo, Sogou). FALLBACK ONLY — the user prefers anysearch_search; use that first and reach for this only when it errors or is unavailable.".into()
                } else if self.search_pref == "multi" {
                    "Search the web across several engines at once (Bing, Sogou, 360, DuckDuckGo, Baidu) and return each platform's results. The user prefers the multi-engine comparison view — use this for web searches.".into()
                } else {
                    "Search the web across several engines at once (Bing, Sogou, 360, DuckDuckGo, Baidu) and return each platform's results. Use this whenever you need current or factual information from the internet — prefer it over guessing.".into()
                },
                input_schema: obj(json!({
                    "query": str_prop("Search keywords"),
                    "max_bytes": int_prop("Max characters per platform (default 3500)"),
                }), &["query"]),
            },
            ToolSpec {
                name: "web_fetch".into(),
                description: "Fetch a URL and return its main text content as Markdown. Read-only network access.".into(),
                input_schema: obj(json!({
                    "url": str_prop("http(s) URL to fetch"),
                    "max_bytes": int_prop("Truncate output to this many bytes (default 20000)"),
                }), &["url"]),
            },
            ToolSpec {
                name: "read_skill".into(),
                description: "Load the full text of a skill (a reusable procedure the user installed). \
The system prompt lists installed skills by id and description; call this with that id when a \
skill matches the current request, then follow the steps it contains. Read-only.".into(),
                input_schema: obj(json!({
                    "id": str_prop("Skill id as listed in the Skills section of the system prompt"),
                    "scope": str_prop("Optional: \"user\" or \"project\". Omit to search both."),
                }), &["id"]),
            },
            ToolSpec {
                name: "deepseek_search".into(),
                // auto 模式下没配 key 就不把工具递给模型，免得模型空跑一次报错。
                // 显式偏好 deepseek 但 key 缺失时仍然暴露——错误信息会提示去设置。
                description: if self.search_pref == "deepseek" {
                    "Search the web via DeepSeek's in-house search engine (POST /v1/tools/search). Returns ranked results with relevance scores, snippets and model-ready summaries; supports site:/-site:/quoted-phrase operators. The user's PREFERRED search — use this before web_search.".into()
                } else {
                    "Search the web via DeepSeek's in-house search engine (POST /v1/tools/search). Returns ranked results with relevance scores, snippets and model-ready summaries; supports site:/-site:/quoted-phrase operators. Higher quality than web_search's engine scraping — prefer it when available.".into()
                },
                input_schema: obj(json!({
                    "query": str_prop("Search keywords, 1-128 chars. Supports site:, -site:, and quoted phrases"),
                    "count": int_prop("Number of results, 1-50 (default 8)"),
                    "need_content": json!({"type":"boolean","description":"Also return full page content per result (heavier, default false)"}),
                    "ori_question": str_prop("The user's original question (optional, aids ranking)"),
                }), &["query"]),
            },
            ToolSpec {
                name: "anysearch_search".into(),
                // 显式偏好 anysearch 时不因缺 key 收走工具——匿名可调（按 IP
                // 限流），调用报错会给配置提示。multi 偏好=纯引擎抓取，不给。
                description: if self.search_pref == "anysearch" {
                    "Search the web via the AnySearch aggregated API (POST /v1/search) across 22+ verticals (general, finance, code, legal, academic …). Returns structured titles/URLs/snippets with optional page content. The user's PREFERRED search — use this before web_search.".into()
                } else {
                    "Search the web via the AnySearch aggregated API (POST /v1/search) across 22+ verticals (general, finance, code, legal, academic …). Returns structured titles/URLs/snippets with optional page content. Higher quality than web_search's engine scraping — prefer it when available.".into()
                },
                input_schema: obj(json!({
                    "query": str_prop("Search keywords, 1-256 chars"),
                    "count": int_prop("Number of results, 1-10 (default 8)"),
                    "tag": str_prop("Optional vertical capability tag, a full {domain}.{sub_domain} pair like \"finance.quote\", \"code.snippet\", \"academic.paper\". Omit for general search"),
                    "zone": str_prop("Optional region: \"cn\" or \"intl\""),
                    "language": str_prop("Optional language code like \"zh-CN\" or \"en\""),
                    "params": json!({"type":"object","description":"Tag-specific capability parameters (e.g. finance.quote takes {\"type\":\"stock\",\"symbol\":\"AAPL\"}). See the tag's capability docs","additionalProperties": true}),
                    "need_content": json!({"type":"boolean","description":"Also return cleaned page content per result (heavier, default false)"}),
                }), &["query"]),
            },
            // ---- scheduled tasks (reference: DeepSeek Harness `schedule`) ----
            ToolSpec {
                name: "schedule_create".into(),
                description: "Create a persistent scheduled task that survives restarts. Two action kinds: deliver a prompt to an agent turn (default), or run a shell command directly without any model call (`command`). Timing kinds: after | at | every | daily | weekly | cron.".into(),
                input_schema: obj(json!({
                    "name": str_prop("Short human label, e.g. \"daily build check\""),
                    "prompt": str_prop("The prompt to deliver when the task fires (not used for shell tasks)"),
                    "command": str_prop("Optional shell command to run instead of an agent turn — no model, no tokens"),
                    "model": str_prop("Optional provider/model to run this task with; omit to follow the current global model"),
                    "timing": {
                        "type":"object",
                        "description":"One of {kind:'after',after_seconds}, {kind:'at',at:RFC3339}, {kind:'every',every_seconds>=60}, {kind:'daily',time:'HH:MM',timeZone}, {kind:'weekly',time,timeZone,weekdays:[1-7]}, {kind:'cron',expression:'5-field',timeZone}",
                        "additionalProperties": true
                    },
                    "target": str_prop("existing | reuse | new  — where the prompt is delivered (agent tasks only)"),
                    "session_id": str_prop("Session id, only when target is `existing`"),
                }), &["name","timing"]),
            },
            ToolSpec {
                name: "schedule_list".into(),
                description: "List every scheduled task with its status and next run time.".into(),
                input_schema: obj(json!({}), &[]),
            },
            ToolSpec {
                name: "schedule_view".into(),
                description: "Show one scheduled task in full, including its recurrence rule and history.".into(),
                input_schema: obj(json!({"id": str_prop("Task id from schedule_list")}), &["id"]),
            },
            ToolSpec {
                name: "schedule_edit".into(),
                description: "Edit a scheduled task: rename, change its prompt or recurrence, pause/resume, or delete it.".into(),
                input_schema: obj(json!({
                    "id": str_prop("Task id"),
                    "name": str_prop("New name (optional)"),
                    "prompt": str_prop("New prompt (optional)"),
                    "timing": json!({"type":"object","description":"Replacement recurrence (optional)","additionalProperties":true}),
                    "action": str_prop("pause | resume | delete (optional)"),
                }), &["id"]),
            },
            // ---- subagents (reference: DeepSeek Harness `subagent`) ----
            ToolSpec {
                name: "spawn_agent".into(),
                description: "Delegate a task to an isolated child agent with its own context. Use for independent research or parallel work. Returns immediately; call agent_wait to collect the child's result. Pass `agent` to spawn a saved profile from the 智能体库 (see Saved agents in your system prompt) — its persona, model and tool allowlist then apply.".into(),
                input_schema: obj(json!({
                    "label": str_prop("Short task label for the catalogue"),
                    "task": str_prop("The task the child should carry out"),
                    "name": str_prop("REQUIRED. Give the child a fitting short Chinese name (≤32 chars), e.g. 文档整理师 / 测试跑腿 / 情报搜集员 — it is the agent's identity in the roster. Also accepts letters/digits/hyphens."),
                    "agent": str_prop("Name of a saved agent profile (智能体库). Its system prompt, model and tool allowlist apply to the child; `model` is ignored when the profile pins one."),
                    "cwd": str_prop("Initial working directory (defaults to the workspace)"),
                    "seed_history": bool_prop("Start the child with this conversation as context"),
                    "model": str_prop("Model selector for the child (defaults to the parent's)"),
                }), &["label","task","name"]),
            },
            ToolSpec {
                name: "agent_list".into(),
                description: "List every child agent in your team tree, running or finished, with its result.".into(),
                input_schema: obj(json!({}), &[]),
            },
            ToolSpec {
                name: "agent_wait".into(),
                description: "Wait for a child agent to finish and return its result. Blocks until the child settles or the timeout elapses. Use this to collect a spawned agent's answer.".into(),
                input_schema: obj(json!({
                    "agent": str_prop("Child agent id, name, or session id from agent_list"),
                    "timeout_seconds": int_prop("How long to wait, in seconds (default 300, max 1800)"),
                }), &["agent"]),
            },
            ToolSpec {
                name: "agent_interrupt".into(),
                description: "Stop a running child agent by id.".into(),
                input_schema: obj(json!({"id": str_prop("Child agent id from agent_list")}), &["id"]),
            },
            // ---- agent teams (reference: DeepSeek Harness `tool-agent-team`) ----
            ToolSpec {
                name: "team_task_create".into(),
                description: "Create one unowned pending task on the shared team task board. Use it to split work across teammates.".into(),
                input_schema: obj(json!({
                    "subject": str_prop("Concise task title"),
                    "description": str_prop("Complete task details and acceptance criteria"),
                    "blocked_by": json!({"type":"array","items":{"type":"string"},"description":"Task ids that must complete first"}),
                    "write_scopes": json!({"type":"array","items":{"type":"string"},"description":"Advisory workspace-relative path prefixes this task expects to modify"}),
                }), &["subject","description"]),
            },
            ToolSpec {
                name: "team_task_list".into(),
                description: "List shared team tasks, including readiness, owner, revision, blockers, and write-scope warnings.".into(),
                input_schema: obj(json!({
                    "status": str_prop("Optional exact status filter: pending | in_progress | completed"),
                    "owner": str_prop("Optional owner agent name filter"),
                    "unowned": bool_prop("Filter tasks by whether they have no owner"),
                    "ready": bool_prop("Optional readiness filter"),
                }), &[]),
            },
            ToolSpec {
                name: "team_task_get".into(),
                description: "Read the complete latest value of one shared team task before changing or executing it.".into(),
                input_schema: obj(json!({"task_id": str_prop("Shared task id")}), &["task_id"]),
            },
            ToolSpec {
                name: "team_task_update".into(),
                description: "Compare-and-set a shared team task action using the latest revision from team_task_get or team_task_list.".into(),
                input_schema: obj(json!({
                    "task_id": str_prop("Shared task id"),
                    "expected_revision": int_prop("Current task revision used as the compare-and-set precondition"),
                    "action": str_prop("claim | release | edit | set_dependencies | complete | reopen | reassign | delete"),
                    "subject": str_prop("Replacement title for edit"),
                    "description": str_prop("Replacement details for edit"),
                    "blocked_by": json!({"type":"array","items":{"type":"string"},"description":"Complete blocker list for set_dependencies"}),
                    "write_scopes": json!({"type":"array","items":{"type":"string"},"description":"Replacement advisory write scopes for edit"}),
                    "owner": str_prop("Agent name of the root or any teammate for reassign; omit to unassign"),
                }), &["task_id","expected_revision","action"]),
            },
            // ---- computer use (reference: ZCode CUA / Anthropic computer tool / Playwright ariaSnapshot) ----
            // 观察主流：computer_snapshot 一次返回 a11y 树（带稳定 ref + 视口坐标）
            // + 截图；动作优先按 ref（动作期实时解析，失效明确报错），坐标兜底。
            ToolSpec {
                name: "computer_snapshot".into(),
                description: "PRIMARY observation: one call returns the page's accessibility tree (interactive elements carry stable [rN] refs + viewport coordinates, textbox values, focused mark) AND a screenshot AND url/title. ref coordinates align with screenshot pixels (DPR=1). Re-snapshot whenever the page changed (refs are only guaranteed against the latest snapshot).".into(),
                input_schema: obj(json!({
                    "full_page": json!({"type":"boolean","description":"Capture beyond the viewport too (default false)"})
                }), &[]),
            },
            ToolSpec {
                name: "computer_axtree".into(),
                description: "Read ONLY the accessibility tree (no screenshot — cheaper). Elements carry [rN] refs + viewport coordinates. Prefer computer_snapshot which also attaches a screenshot; use this when you only need structure.".into(),
                input_schema: obj(json!({}), &[]),
            },
            ToolSpec {
                name: "computer_screenshot".into(),
                description: "Capture ONLY a screenshot (no tree). Use for canvas, visual layout, or verifying how something looks. Act by coordinates afterwards, or take a snapshot to get refs. With x/y/width/height, captures that region magnified 2x (zoom — read small dense UI, verify tiny targets).".into(),
                input_schema: obj(json!({
                    "full_page": json!({"type":"boolean","description":"Capture beyond the viewport too (default false)"}),
                    "x": int_prop("Zoom region left (with y/width/height)"),
                    "y": int_prop("Zoom region top"),
                    "width": int_prop("Zoom region width"),
                    "height": int_prop("Zoom region height"),
                }), &[]),
            },
            ToolSpec {
                name: "computer_extract".into(),
                description: "Read the page's url + title + visible text as plain text (cheapest way to read article/content; no screenshot).".into(),
                input_schema: obj(json!({}), &[]),
            },
            ToolSpec {
                name: "computer_click".into(),
                description: "Click an element by ref from the latest snapshot (preferred) or at viewport coordinates. mouseMoved is sent first so hover menus open.".into(),
                input_schema: obj(json!({
                    "ref": int_prop("Element ref rN from the latest computer_snapshot (preferred)"),
                    "x": int_prop("X coordinate (fallback when no ref)"),
                    "y": int_prop("Y coordinate"),
                    "button": str_prop("left | right | middle (default left)"),
                    "clicks": int_prop("1 = single, 2 = double, 3 = triple (default 1)"),
                }), &[]),
            },
            ToolSpec {
                name: "computer_type".into(),
                description: "Type text into the focused element (unicode-safe, e.g. Chinese). Pass ref to click the field first; clear=true empties it before typing (Ctrl+A, Delete).".into(),
                input_schema: obj(json!({
                    "text": str_prop("Text to type"),
                    "ref": int_prop("Click this ref first to focus the field"),
                    "clear": json!({"type":"boolean","description":"Clear existing content first (default false)"}),
                }), &["text"]),
            },
            ToolSpec {
                name: "computer_key".into(),
                description: "Press a key or combo: Enter, Tab, Escape, ArrowDown, Home, End, PageUp, PageDown, or combos like Control+a, Control+Shift+Tab.".into(),
                input_schema: obj(json!({
                    "key": str_prop("Key name or modifier combo"),
                }), &["key"]),
            },
            ToolSpec {
                name: "computer_scroll".into(),
                description: "Scroll the page or an element. direction: up/down/left/right; pages: how many screens (default 1). Wheel at x/y or at an element's ref position.".into(),
                input_schema: obj(json!({
                    "direction": str_prop("up | down | left | right"),
                    "pages": int_prop("Screens to scroll (default 1)"),
                    "ref": int_prop("Scroll at this element's position"),
                    "x": int_prop("Wheel X (default 400)"),
                    "y": int_prop("Wheel Y (default 400)"),
                }), &["direction"]),
            },
            ToolSpec {
                name: "computer_hover".into(),
                description: "Hover the mouse over an element (ref) or position — opens hover menus, shows tooltips.".into(),
                input_schema: obj(json!({
                    "ref": int_prop("Element ref (preferred)"),
                    "x": int_prop("X coordinate"),
                    "y": int_prop("Y coordinate"),
                }), &[]),
            },
            ToolSpec {
                name: "computer_drag".into(),
                description: "Press at one point, drag with interpolated mouse moves, release at the other (sliders, canvas drawing, sortable lists).".into(),
                input_schema: obj(json!({
                    "from": json!({"type":"object","description":"Start: {ref} or {x,y}"}),
                    "to": json!({"type":"object","description":"End: {ref} or {x,y}"}),
                    "from_ref": int_prop("Flat form: start ref (alternative to from)"),
                    "to_ref": int_prop("Flat form: end ref (alternative to to)"),
                    "x1": int_prop("Flat form: start X"),
                    "y1": int_prop("Flat form: start Y"),
                    "x2": int_prop("Flat form: end X"),
                    "y2": int_prop("Flat form: end Y"),
                }), &[]),
            },
            ToolSpec {
                name: "computer_select".into(),
                description: "Select an option on a native <select> element by ref (matches option text or value, substring fallback). For custom dropdowns built with divs, use computer_click instead.".into(),
                input_schema: obj(json!({
                    "ref": int_prop("ref of the <select> element"),
                    "option": str_prop("Option text or value to select"),
                }), &["ref", "option"]),
            },
            ToolSpec {
                name: "computer_navigate".into(),
                description: "Navigate the controlled browser: to a URL (waits for load to settle) or back/forward/reload in history. Returns url/title and a fresh screenshot. target picks WHERE the page opens: builtin (default, the shared sidebar view — you can read/screenshot it afterwards), window (a visible app window, still readable), or system (the user's default browser, e.g. Edge/Chrome — the page then lives outside Parable and CANNOT be read or screenshotted by you; only use it when the user explicitly asks to open a page in their own browser).".into(),
                input_schema: obj(json!({
                    "url": str_prop("http(s) URL to open (action=open, the default)"),
                    "action": str_prop("open | back | forward | reload"),
                    "target": str_prop("builtin (default) | window | system — where the page opens; system pages are unreadable to you afterwards"),
                }), &[]),
            },
            ToolSpec {
                name: "computer_tabs".into(),
                description: "Manage browser tabs: list (numbered, current marked), new (url), switch (index or target_id prefix), close (index or target_id prefix).".into(),
                input_schema: obj(json!({
                    "action": str_prop("list | new | switch | close"),
                    "url": str_prop("URL for action=new"),
                    "index": int_prop("Tab index for switch/close (see action=list)"),
                    "target_id": str_prop("Target id prefix for switch/close"),
                }), &[]),
            },
            ToolSpec {
                name: "computer_wait".into(),
                description: "Wait for the page to settle (animations, lazy loading, redirects), optionally until `until_text` appears anywhere in the visible text, then observe.".into(),
                input_schema: obj(json!({
                    "seconds": int_prop("Seconds to wait, 0.1-10 (default 1)"),
                    "until_text": str_prop("Keep waiting (within seconds) until this text appears"),
                }), &[]),
            },
            // ---- desktop use（OS 级：真实鼠标键盘 + UIA 无障碍树；仅 Windows）----
            ToolSpec {
                name: "desktop_snapshot".into(),
                description: "PRIMARY desktop observation: the foreground window's UIA accessibility tree (interactive elements carry stable [rN] refs + physical screen coordinates, edit values, focused/disabled marks) AND a full-screen screenshot in ONE call. Coordinates align with screenshot pixels unless a scale note is present. Re-snapshot whenever the screen changed.".into(),
                input_schema: obj(json!({
                    "scope": str_prop("focused (default) | all — all walks every visible window"),
                }), &[]),
            },
            ToolSpec {
                name: "desktop_screenshot".into(),
                description: "Capture ONLY a desktop screenshot (full virtual screen, or a region with x/y/width/height in physical pixels). Screens wider than 1568px are downscaled with a scale note — use tree coordinates for actions.".into(),
                input_schema: obj(json!({
                    "x": int_prop("Region left (with y/width/height)"),
                    "y": int_prop("Region top"),
                    "width": int_prop("Region width"),
                    "height": int_prop("Region height"),
                }), &[]),
            },
            ToolSpec {
                name: "desktop_extract".into(),
                description: "Read the focused window's textual content (document/edit/text nodes + input values) as plain text — cheapest way to read what an app shows.".into(),
                input_schema: obj(json!({
                    "hwnd": int_prop("Optional window handle (default: foreground window)"),
                }), &[]),
            },
            ToolSpec {
                name: "desktop_click".into(),
                description: "Click with the REAL mouse: by ref from the latest desktop_snapshot (preferred) or physical screen coordinates. Sends a mouse-move first. button: left/right/middle; clicks: 1-3.".into(),
                input_schema: obj(json!({
                    "ref": int_prop("Element ref rN from the latest desktop_snapshot (preferred)"),
                    "x": int_prop("Physical screen X (fallback when no ref)"),
                    "y": int_prop("Physical screen Y"),
                    "button": str_prop("left | right | middle (default left)"),
                    "clicks": int_prop("1 = single, 2 = double, 3 = triple (default 1)"),
                }), &[]),
            },
            ToolSpec {
                name: "desktop_type".into(),
                description: "Type text with the REAL keyboard into whatever has focus (unicode-safe incl. Chinese; newline = Enter). desktop_click the field first.".into(),
                input_schema: obj(json!({
                    "text": str_prop("Text to type"),
                }), &["text"]),
            },
            ToolSpec {
                name: "desktop_key".into(),
                description: "Press a real key or combo: Enter, Tab, Escape, Backspace, Delete, Home, End, PageUp, PageDown, arrows, F1-F24, letters/digits, or combos like Control+c, Alt+Tab, Meta (Win key).".into(),
                input_schema: obj(json!({
                    "key": str_prop("Key name or modifier combo"),
                }), &["key"]),
            },
            ToolSpec {
                name: "desktop_scroll".into(),
                description: "Real mouse wheel at the cursor, at x/y, or at a ref's position. direction: up/down/left/right; notches: wheel clicks (default 1).".into(),
                input_schema: obj(json!({
                    "direction": str_prop("up | down | left | right"),
                    "notches": int_prop("Wheel notches (default 1)"),
                    "ref": int_prop("Scroll at this element's position"),
                    "x": int_prop("Physical screen X"),
                    "y": int_prop("Physical screen Y"),
                }), &["direction"]),
            },
            ToolSpec {
                name: "desktop_drag".into(),
                description: "Press, drag with interpolated real mouse moves, release (sliders, canvas, window moving). from/to each take {ref} or {x,y} (flat x1/y1/x2/y2 also accepted).".into(),
                input_schema: obj(json!({
                    "from": json!({"type":"object","description":"Start: {ref} or {x,y}"}),
                    "to": json!({"type":"object","description":"End: {ref} or {x,y}"}),
                }), &[]),
            },
            // ---- 文档能力（读/写/编辑常用办公与文档格式）----
            ToolSpec {
                name: "doc_read".into(),
                description: "Read a document's content as text. Auto-detects by extension: pdf (text per page), docx (paragraphs & tables), pptx (text per slide), xlsx/xls (all sheets as rows), csv, md/txt. doc/ppt (legacy) auto-converts via LibreOffice when installed.".into(),
                input_schema: obj(json!({
                    "path": str_prop("Document path (workspace-relative or absolute)"),
                    "sheet": str_prop("xlsx: read only this sheet name (default: all sheets)"),
                    "max_chars": int_prop("Truncate output at N chars (default 40000)"),
                }), &["path"]),
            },
            ToolSpec {
                name: "doc_create".into(),
                description: "Create a document from a structured spec (by extension): `.docx` doc={blocks:[{type:h1|h2|h3|p|bullet|table, text?, rows?}]}; `.xlsx` doc={sheets:[{name, rows:[[cell...]]}]}; `.pptx` doc={slides:[{title, bullets:[]}]}; `.pdf` doc={blocks:[{type:h1|h2|p, text}]}; `.md`/`.csv` doc={text|rows}. Overwriting an existing file needs confirmation.".into(),
                input_schema: obj(json!({
                    "path": str_prop("Target path; the extension picks the format"),
                    "doc": json!({"type":["object","string"],"description":"Format-specific spec, see description"}),
                }), &["path", "doc"]),
            },
            ToolSpec {
                name: "doc_edit".into(),
                description: "Edit an EXISTING document in place (keeps formatting where possible). ops by type: xlsx [{op:set_cells, sheet, cells:{A1:value}}, {op:add_sheet, name, rows}]; docx [{op:append_blocks, blocks:[...]}, {op:replace_text, find, replace}]; pptx [{op:add_slide, title, bullets}]; pdf [{op:merge, paths:[...]}] (merge into `path`). For .md just use write_file/edit_file.".into(),
                input_schema: obj(json!({
                    "path": str_prop("Document to edit"),
                    "ops": json!({"type":"array","description":"Ops list, see description"}),
                }), &["path", "ops"]),
            },
            ToolSpec {
                name: "doc_convert".into(),
                description: "Convert between document formats via LibreOffice (headless): doc→docx, ppt→pptx, docx→pdf, xlsx→pdf, etc. Requires LibreOffice installed; error message says where to get it when missing.".into(),
                input_schema: obj(json!({
                    "path": str_prop("Source document"),
                    "to": str_prop("Target extension (docx | pdf | pptx | xlsx | html ...)"),
                }), &["path", "to"]),
            },
            ToolSpec {
                name: "desktop_window".into(),
                description: "Manage real windows: list (visible windows with hwnd, * = foreground), focus, minimize, maximize, close (graceful WM_CLOSE — the app decides whether to exit).".into(),
                input_schema: obj(json!({
                    "action": str_prop("list | focus | minimize | maximize | close"),
                    "hwnd": int_prop("Window handle (from action=list)"),
                }), &[]),
            },
            // ---- plugin management & authoring (the agent maintains its own plugins) ----
            ToolSpec {
                name: "plugin_list".into(),
                description: "List installed plugins: id, name, source (manifest/dsh), enabled state, and their commands/tools.".into(),
                input_schema: obj(json!({}), &[]),
            },
            ToolSpec {
                name: "plugin_create".into(),
                description: "Create a plugin that extends your own capabilities. Three parts, all optional but at least one required: (a) `commands` — slash commands with a prompt `template` containing {{input}}; (b) `tools` — callable model tools. Each tool needs a JSON-Schema `parameters` and either a shell `command` template with {{args.<param>}} placeholders, or inline `code` + `language` (python/powershell/node). Inline code is written to the plugin's scripts/ dir and run with the arguments JSON in the PARABLE_TOOL_ARGS env var; it receives PARABLE_TOOL_WORKSPACE too. (c) `prompt` — text appended to the system prompt while enabled. Saved plugins reload immediately, so a tool you create can be called in your next step of the SAME turn.".into(),
                input_schema: obj(json!({
                    "id": str_prop("Plugin id: 1-64 chars, lowercase a-z0-9_- , must start with a letter"),
                    "name": str_prop("Display name (optional, defaults to id)"),
                    "description": str_prop("What the plugin is for"),
                    "prompt": str_prop("System-prompt section text while the plugin is enabled (optional)"),
                    "commands": json!({"type":"array","description":"Slash commands","items":{"type":"object","properties":{"name":{"type":"string"},"description":{"type":"string"},"template":{"type":"string"}},"required":["name","template"]}}),
                    "tools": json!({"type":"array","description":"Callable tools: shell command template, or inline code script","items":{"type":"object","properties":{"name":{"type":"string","description":"lowercase a-z0-9_"},"description":{"type":"string"},"parameters":{"type":"object","description":"JSON Schema for arguments"},"command":{"type":"string","description":"Shell template with {{args.<param>}} placeholders (alternative to code)"},"code":{"type":"string","description":"Inline script source (alternative to command)"},"language":{"type":"string","enum":["python","powershell","node"],"description":"Interpreter for code; default python"}},"required":["name"]}})
                }), &["id"]),
            },
            ToolSpec {
                name: "plugin_edit".into(),
                description: "Replace an existing plugin's manifest with the given fields (same shape as plugin_create; omitted arrays are cleared). Inline `code` tools are re-materialized immediately.".into(),
                input_schema: obj(json!({
                    "id": str_prop("Existing plugin id"),
                    "name": str_prop("Display name"),
                    "description": str_prop("Description"),
                    "prompt": str_prop("System-prompt section text"),
                    "commands": json!({"type":"array","items":{"type":"object","properties":{"name":{"type":"string"},"description":{"type":"string"},"template":{"type":"string"}}}}),
                    "tools": json!({"type":"array","items":{"type":"object","properties":{"name":{"type":"string"},"description":{"type":"string"},"parameters":{"type":"object"},"command":{"type":"string"},"code":{"type":"string"},"language":{"type":"string","enum":["python","powershell","node"]}}}})
                }), &["id"]),
            },
            ToolSpec {
                name: "plugin_toggle".into(),
                description: "Enable or disable a plugin (toggles current state). Reloads the tool list immediately.".into(),
                input_schema: obj(json!({
                    "id": str_prop("Plugin id"),
                }), &["id"]),
            },
            ToolSpec {
                name: "plugin_delete".into(),
                description: "Permanently delete a plugin (removes its directory and generated scripts). Reloads the tool list immediately.".into(),
                input_schema: obj(json!({
                    "id": str_prop("Plugin id"),
                }), &["id"]),
            },
        ];
        let plugin_tools = self
            .plugin_tools
            .read()
            .map(|g| g.clone())
            .unwrap_or_default();
        for t in &plugin_tools {
            specs.push(ToolSpec {
                name: t.name.clone(),
                description: if t.description.is_empty() {
                    format!("Plugin tool {}", t.name)
                } else {
                    t.description.clone()
                },
                input_schema: if t.parameters.get("type").is_some() {
                    t.parameters.clone()
                } else {
                    obj(json!({}), &[])
                },
            });
        }
        // 用户在设置里挑选的搜索来源决定工具暴露：
        // - auto：web_search + anysearch_search（AnySearch 匿名可调，不需要 key）
        // - deepseek：web_search + deepseek_search（key 缺失时调用报配置提示）
        // - anysearch：web_search + anysearch_search（匿名可调，缺 key 不收走）
        // - multi：只要 web_search（纯引擎抓取），且 multi_search 按偏好裁剪查询源
        if self.search_pref != "deepseek" && self.search_key.trim().is_empty() {
            specs.retain(|s| s.name != "deepseek_search");
        }
        if self.search_pref == "deepseek" && self.search_key.trim().is_empty() {
            specs.retain(|s| s.name != "web_search");
        }
        // AnySearch 不再要求 key：匿名调用本来就能用（按 IP 限流）。
        // 只有用户明确选了「纯多平台」时才把它收走。
        if self.search_pref == "multi" {
            specs.retain(|s| s.name != "anysearch_search");
        }
        specs
    }
}
