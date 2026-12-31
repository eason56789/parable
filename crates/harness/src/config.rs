use crate::error::HarnessError;
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

pub const PERMISSION_MODES: [&str; 3] = ["ask", "ws", "full"];

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ModelConfig {
    #[serde(default)]
    pub id: String,
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub context: u64,
    #[serde(default)]
    pub vision: bool,
    #[serde(default = "default_true")]
    pub tools: bool,
    /// Accepts the provider's `thinking` parameter (extended reasoning).
    #[serde(default)]
    pub thinking: bool,
    #[serde(default = "default_true")]
    pub enabled: bool,
    /// Max tokens the model may answer with (0 = provider default).
    #[serde(default)]
    pub max_output: u64,
    /// Reasoning effort levels, low → high. The chat UI's thinking level maps
    /// onto these names.
    #[serde(default)]
    pub levels: Vec<String>,
    /// JSON template written into the request body; `{level}` is replaced with
    /// the level name. Empty means "don't send a reasoning parameter".
    #[serde(default)]
    pub mapping: String,
    /// Extra capabilities beyond vision/tools.
    #[serde(default)]
    pub structured: bool,
    #[serde(default)]
    pub native_search: bool,
    /// 备用模型 id（同 provider 内）：主模型连接失败 / 5xx / 429 / 超时且尚未
    /// 产生部分输出时，按列表顺序降级一次。留空 = 不启用 fallback 链。
    #[serde(default)]
    pub fallbacks: Vec<String>,
}

impl Default for ModelConfig {
    fn default() -> Self {
        Self {
            id: String::new(),
            name: String::new(),
            context: 0,
            vision: false,
            tools: true,
            thinking: false,
            enabled: true,
            max_output: 0,
            levels: Vec::new(),
            mapping: String::new(),
            structured: false,
            native_search: false,
            fallbacks: Vec::new(),
        }
    }
}

/// 模型默认推理等级（不含隐含的 0 档 Off）。
/// DeepSeek 官方 API 的强度档位是 low / high / max（关闭用 thinking.type=disabled），
/// 与通用的 low / medium / high 不一样；模型配置里的 levels 非空时始终优先。
pub const DEEPSEEK_THINKING_LEVELS: [&str; 3] = ["low", "high", "max"];
pub const DEFAULT_THINKING_LEVELS: [&str; 3] = ["low", "medium", "high"];

pub fn provider_is_deepseek(p: &ProviderConfig) -> bool {
    format!("{} {} {}", p.id, p.name, p.base_url)
        .to_ascii_lowercase()
        .contains("deepseek")
}

fn clean_levels(levels: &[String]) -> Vec<String> {
    levels
        .iter()
        .map(|s| s.trim().to_string())
        .filter(|s| {
            !s.is_empty()
                && !matches!(
                    s.to_ascii_lowercase().as_str(),
                    "off" | "none" | "disabled"
                )
        })
        .take(3)
        .collect()
}

/// 一个模型实际暴露给聊天 UI 的推理等级（0 档 Off 由前端/协议层统一补）。
pub fn model_levels(p: &ProviderConfig, m: &ModelConfig) -> Vec<String> {
    let levels = clean_levels(&m.levels);
    if !levels.is_empty() {
        return levels;
    }
    if provider_is_deepseek(p) || m.id.to_ascii_lowercase().contains("deepseek") {
        DEEPSEEK_THINKING_LEVELS.iter().map(|s| s.to_string()).collect()
    } else {
        DEFAULT_THINKING_LEVELS.iter().map(|s| s.to_string()).collect()
    }
}

fn default_true() -> bool {
    true
}

#[derive(Clone, Serialize, Deserialize)]
pub struct ProviderConfig {
    pub id: String,
    pub name: String,
    #[serde(default = "default_color")]
    pub color: String,
    #[serde(default)]
    pub icon: String,
    #[serde(default = "default_true")]
    pub enabled: bool,
    #[serde(default, alias = "baseUrl")]
    pub base_url: String,
    /// `anthropic` | `openai` | `responses`
    #[serde(default = "default_api")]
    pub api: String,
    #[serde(default)]
    pub key: String,
    #[serde(default)]
    pub models: Vec<ModelConfig>,
}

impl std::fmt::Debug for ProviderConfig {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        // WEB-2：key 不随派生 Debug 明文落日志；非空保留前 4 位 + `***`，空则 `***`。
        let key: String = if self.key.is_empty() {
            "***".to_string()
        } else {
            let head: String = self.key.chars().take(4).collect();
            format!("{head}***")
        };
        f.debug_struct("ProviderConfig")
            .field("id", &self.id)
            .field("name", &self.name)
            .field("color", &self.color)
            .field("icon", &self.icon)
            .field("enabled", &self.enabled)
            .field("base_url", &self.base_url)
            .field("api", &self.api)
            .field("key", &key)
            .field("models", &self.models)
            .finish()
    }
}

fn default_color() -> String {
    "#4d6bfe".to_string()
}
fn default_api() -> String {
    "anthropic".to_string()
}

/// 阶段四·沙箱 v1 配置。默认 `off`：与改前行为完全一致，不拦截、不标注。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SandboxConfig {
    /// `off`（默认，保持既有行为）| `warn`（越权只记录并在结果里标注）|
    /// `enforce`（越出工作区的写直接拒绝；出站网络默认拒，仅白名单放行）。
    #[serde(default = "default_sandbox_mode")]
    pub mode: String,
    /// 出站网络允许的域名/IP 前缀白名单（大小写不敏感、按后缀匹配）。
    /// 空 = 不额外放行。仅在 `enforce` 下参与拦截；`off`/`warn` 不读它。
    #[serde(default)]
    pub network_allow: Vec<String>,
}

impl Default for SandboxConfig {
    fn default() -> Self {
        Self {
            mode: default_sandbox_mode(),
            network_allow: Vec::new(),
        }
    }
}

fn default_sandbox_mode() -> String {
    "off".to_string()
}

impl ProviderConfig {
    /// Return this provider with the API key masked for display.
    pub fn masked(&self) -> ProviderConfig {
        let mut p = self.clone();
        p.key = mask_key(&self.key);
        p
    }

    pub fn model(&self, id: &str) -> Option<&ModelConfig> {
        self.models.iter().find(|m| m.id == id && m.enabled)
    }
}

/// 按字符边界安全掩码：非 ASCII key 也不能 panic（修复字节下标截断越界）。
pub fn mask_key(key: &str) -> String {
    if key.is_empty() {
        return String::new();
    }
    let n = key.chars().count();
    if n <= 8 {
        "•".repeat(n)
    } else {
        let head: String = key.chars().take(4).collect();
        let tail: String = key.chars().skip(n - 4).collect();
        format!("{head}…{tail}")
    }
}

/// MCP env/headers 的掩码回显保护：PATCH / AI 更新里含掩码标记（`…` / `•`）的
/// value 用已存的真值顶回去，同 key 才顶（key 变了就是用户在改条目，照单全收）。
pub fn restore_masked_pairs(incoming: &mut [(String, String)], stored: &[(String, String)]) {
    for (k, v) in incoming.iter_mut() {
        if (v.contains('…') || v.contains('•')) && !v.is_empty() {
            if let Some((_, real)) = stored.iter().find(|(sk, _)| sk == k) {
                *v = real.clone();
            }
        }
    }
}

/// 当前 Unix 时间戳（秒），用于损坏文件备份命名。
fn unix_ts() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Config {
    #[serde(default)]
    pub name: String,
    #[serde(default = "default_lang")]
    pub lang: String,
    #[serde(default = "default_theme")]
    pub theme: String,
    #[serde(default = "default_font")]
    pub font: String,
    #[serde(default = "default_size")]
    pub size: u32,
    /// 界面字号（侧栏、设置页、状态栏）。聊天正文字号是 `size`，两者分开，
    /// 调界面字号不会连带把正文放大——ZCode 的 `--ui-font-size` 也是这个分工。
    #[serde(default = "default_ui_size")]
    pub ui_size: u32,
    /// 中文正文的行距倍数（1.3–2.2）。写文章和读代码需要的手感不同。
    #[serde(default = "default_line_height")]
    pub line_height: f32,
    /// 代码块 / diff / 终端字号。
    #[serde(default = "default_code_size")]
    pub code_size: u32,
    /// 消息密度：`airy` | `cozy` | `compact`，控制段落与气泡之间的留白。
    #[serde(default = "default_density")]
    pub density: String,
    #[serde(default = "default_width")]
    pub width: u32,
    #[serde(default = "default_accent")]
    pub accent: String,
    #[serde(default = "default_speed")]
    pub speed: u32,
    #[serde(default = "default_cd")]
    pub cd: u32,
    #[serde(default = "default_blur")]
    pub blur: u32,
    #[serde(default = "default_sf")]
    pub sf: f32,
    /// 逐字浮起动画：字间延迟（ms）。
    #[serde(default = "default_tr_stagger")]
    pub tr_stagger: u32,
    /// 逐字浮起动画：单字时长（ms）。
    #[serde(default = "default_tr_dur")]
    pub tr_dur: u32,
    /// 逐字浮起动画：上移距离（px）。
    #[serde(default = "default_tr_dist")]
    pub tr_dist: u32,
    /// 逐字动画样式：`rise`（逐字浮起）或 `blur`（原版模糊放大）。
    #[serde(default = "default_char_anim")]
    pub char_anim: String,
    #[serde(default = "default_anim")]
    pub anim: f32,
    /// 一键关闭全部动画：过渡、逐字打字、粒子。优先于 `anim` 速率。
    #[serde(default)]
    pub anim_off: bool,
    /// 一键关闭所有模糊效果：流式逐字模糊、界面动效模糊、毛玻璃与底图模糊。
    #[serde(default)]
    pub blur_off: bool,
    #[serde(default = "default_true")]
    pub stream: bool,
    #[serde(default = "default_true")]
    pub think: bool,
    #[serde(default = "default_true")]
    pub side: bool,
    #[serde(default)]
    pub prefs: String,
    /// `providerId/modelId` of the currently selected model.
    #[serde(default)]
    pub model: String,
    #[serde(default = "default_perm")]
    pub permission_mode: String,
    #[serde(default = "default_lvl")]
    pub thinking_level: u32,
    /// 当前生效的工作区（绝对路径）。空串表示「不在项目中」，Agent 回退到进程 cwd。
    #[serde(default)]
    pub workspace: String,
    /// 用户添加的工作区列表（绝对路径）。`workspace` 指向其中之一时才算
    /// 「已选定工作区」；列表可以为空，也可以有多个，用户随时切换。
    #[serde(default)]
    pub workspaces: Vec<String>,
    #[serde(default)]
    pub providers: Vec<ProviderConfig>,
    /// Extra system prompt appended after the built-in one.
    ///
    /// 两处提示词都支持 `{{变量}}` 占位符（见 `agent::expand_placeholders`）：
    /// 日期、模型、时区、工作区、权限模式等会在每轮发送前替换成真实值。
    #[serde(default)]
    pub system_prompt: String,
    /// Raw system prompt at the transport level: when non-empty it REPLACES the
    /// entire built-in prompt — the exact string sent as `system` in the request
    /// body to the provider. `{{workspace}}` and `{{permission_mode}}` are
    /// substituted. Plan-mode safety lines are still appended when plan mode is on.
    #[serde(default)]
    pub system_prompt_raw: String,
    /// 提示词注入：可开关、带优先级与注入位置的独立片段（对齐 RikkaHub 的
    /// ModeInjection）。整表替换式持久化（同 `profiles`/`hooks`）。
    #[serde(default)]
    pub injections: Vec<InjectionConfig>,
    /// 用户编辑过的**内置提示词**。空 = 使用编译期常量
    /// `agent::BUILTIN_PROMPT_TEMPLATE`。
    ///
    /// 存整份文本而不是只存「改动片段」：用户可能在任意位置增删段落，diff 式
    /// 存储要处理冲突与顺序，收益不抵复杂度。代价是升级时不会自动拿到新版
    /// 模板——设置页提供「恢复默认」按钮，点了就回到常量并提示会丢失修改。
    #[serde(default)]
    pub builtin_template: String,
    /// 用户昵称：`{{user}}` / `{{nickname}}` 的取值。空则回退到 `user`。
    #[serde(default)]
    pub user_nickname: String,
    /// 助手名：`{{char}}` 的取值。空则回退到 `Parable`。
    #[serde(default)]
    pub assistant_name: String,
    /// 语言环境：`{{locale}}` 的取值（如 `zh-CN`）。空则按系统环境推断。
    #[serde(default)]
    pub locale: String,
    /// DeepSeek Search API key (`/v1/tools/search`). Empty disables the
    /// `deepseek_search` tool. Stored locally, masked in the API echo.
    #[serde(default)]
    pub search_key: String,
    /// AnySearch API key (`POST /v1/search`). Empty lets the tool fall back to
    /// anonymous calls (IP-rate-limited by the service). Stored locally,
    /// masked in the API echo.
    #[serde(default)]
    pub anysearch_key: String,
    /// Which search the user prefers: "auto" | "deepseek" | "anysearch" | "multi".
    /// Steers tool exposure and what `web_search` queries.
    #[serde(default = "default_search_pref")]
    pub search_pref: String,
    /// 搜索供应商管理页的列表（顺序即优先级）：每项 { kind, name, enabled }。
    /// kind ∈ anysearch | deepseek | engines；mode 为空时按旧行为三家全开。
    #[serde(default = "default_search_providers")]
    pub search_providers: Vec<SearchProviderCfg>,
    /// What Enter does while a turn is running: `queue` (deliver after the
    /// current turn) or `steer` (inject at the next model-step boundary).
    #[serde(default = "default_followup_mode")]
    pub followup_mode: String,

    // ---- Agent 行为 ---------------------------------------------------
    /// 上下文将满时自动压缩历史（Claude autoCompact / Gemini compression
    /// 同款标配）。关闭后超限的轮次直接报错。
    #[serde(default = "default_true")]
    pub compaction_enabled: bool,
    /// 压缩触发阈值：上下文占用百分比（50-95）。
    #[serde(default = "default_compaction_pct")]
    pub compaction_pct: u32,
    /// 模型采样温度（None = 不覆盖，用各 provider 现有默认值）。
    /// 配置键保持 snake_case；不进项目 overlay 白名单（OVERLAY_KEYS）——
    /// 项目文件不得替用户决定采样行为。None 不落盘（toml 不支持 None 值）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub temperature: Option<f32>,
    /// 单次回复输出 token 上限（None = 各 provider 现有默认值，agent 历史
    /// 值 8192）。同上不进 overlay 白名单。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_tokens: Option<u32>,
    /// ask_user 提问 120 秒无应答时自动选第一项（无人值守/定时任务场景）。
    #[serde(default)]
    pub ask_auto_resolve: bool,
    /// turn 运行期间阻止系统休眠（Windows SetThreadExecutionState）。
    #[serde(default)]
    pub keep_awake: bool,
    /// 上下文用量告警阈值（前端用量条变色点，50-95）。
    #[serde(default = "default_ctx_warn")]
    pub ctx_warn_pct: u32,
    /// 内置浏览器无头运行（桌面零窗口，侧栏实况截图即视图）。
    /// 关闭 = 可见 app 窗口（围观 agent 操作）。
    #[serde(default = "default_true")]
    pub browser_headless: bool,
    /// 用户点链接时去哪里打开："side"（内置浏览器右侧面板）/ "system"
    /// （系统默认浏览器）。旧值 "window"（独立浏览器窗口）已废弃，读到时
    /// 一律按 "side" 处理。
    #[serde(default = "default_link_target")]
    pub link_target: String,
    /// OS 级桌面接管预允许（TakeoverGate）：开启后 desktop_* 工具不再弹
    /// 「是否允许 Parable 接管你的电脑」确认框。来源有两处——确认框里勾
    /// 「记住我的选择」（takeover.rs answer 的 remember 分支）和设置里的
    /// 开关，二者写同一个字段；关掉即恢复每轮询问。
    #[serde(default)]
    pub desktop_takeover_allowed: bool,

    // ---- 通知 ---------------------------------------------------------
    /// turn 结束且页面在后台时弹系统通知。
    #[serde(default = "default_true")]
    pub notify: bool,
    /// 通知附带提示音（Web Audio 短哔）。
    #[serde(default)]
    pub notify_sound: bool,

    // ---- 会话管理 -----------------------------------------------------
    /// 自动归档 N 天未活跃的会话（0 = 关闭；3/7/14/30 常用档位）。
    #[serde(default)]
    pub auto_archive_days: u32,

    // ---- 代码块 -------------------------------------------------------
    /// 代码块显示行号。
    #[serde(default = "default_true")]
    pub code_line_numbers: bool,
    /// 代码块长行自动换行（默认横向滚动）。
    #[serde(default)]
    pub code_wrap: bool,

    // ---- 网络与隐私 ---------------------------------------------------
    /// 出站 HTTP 代理（http(s)://host:port），作用于模型请求与 web 工具。
    #[serde(default)]
    pub http_proxy: String,
    /// 不走代理的主机后缀/网段列表，逗号分隔。
    #[serde(default)]
    pub http_no_proxy: String,
    /// 阶段四·沙箱 v1：工作区写白名单 + 出站网络开关。默认 off，不改既有行为。
    #[serde(default)]
    pub sandbox: SandboxConfig,

    // ---- 远程访问（手机端 / 第二台机器）--------------------------------
    /// 监听地址。默认 `127.0.0.1`（只有本机能连，保留原有的 DNS rebinding
    /// 防护面）。改成 `0.0.0.0` 或某个具体网卡 IP（如 Tailscale 的 `100.x`）
    /// 才会对外提供服务——这是显式的用户决定，不是默认行为。
    #[serde(default = "default_bind_addr")]
    pub bind_addr: String,
    /// 额外放行的 Host 头（逗号分隔的 `host:port` 或裸主机名）。
    ///
    /// 默认空 = 只认 `127.0.0.1:<port>` / `localhost:<port>`。远程访问时必须
    /// 显式列出手机要用的入口（如 `100.64.1.2:7788`、`my-pc.tailnet.ts.net`），
    /// 否则 host_guard 会 403。**留空最安全**：不列就没人能换 Host 骗过去。
    #[serde(default)]
    pub allowed_hosts: Vec<String>,
    /// 调试：把每次发往模型的请求体（system+tools+history）追加落盘到
    /// logs/model-io.jsonl。只记请求侧（流式响应无完整原文）。
    #[serde(default)]
    pub model_io_log: bool,

    // ---- 输入行为 -----------------------------------------------------
    /// 发送键策略：`enter` = Enter 发送 / Ctrl+Enter 换行；`ctrl` = 反之。
    #[serde(default = "default_enter_mode")]
    pub enter_mode: String,

    // ---- 数据治理 -----------------------------------------------------
    /// 已归档会话保留天数（0 = 永不清理）。超期归档会话在启动时删除。
    #[serde(default)]
    pub session_retention_days: u32,

    // ---- 生命周期 hooks ------------------------------------------------
    /// 生命周期钩子（设置 → Hooks；Claude Code 方言子集）。
    #[serde(default)]
    pub hooks: Vec<crate::hooks::HookConfig>,

    // ---- MCP 服务器 ----------------------------------------------------
    /// stdio MCP 服务器清单（设置 → MCP；工具暴露为 mcp_<server>_<tool>）。
    #[serde(default)]
    pub mcp_servers: Vec<crate::mcp::McpServerConfig>,

    // ---- 模型路由 ------------------------------------------------------
    /// 跨 provider 备用链：`"providerId/modelId"`，最多 5 条；主模型在出流前
    /// 发生超时 / 连接失败 / 429 / 5xx 时，按能力匹配取用一次。
    #[serde(default)]
    pub fallback_chain: Vec<String>,
    /// 工作区之外追加的可访问目录（CLI `--add-dir` 可重复并入）。
    #[serde(default)]
    pub extra_dirs: Vec<String>,

    // ---- 多 Profile ----------------------------------------------------
    /// 命名配置束：模型 + 权限 + 思考强度一键切换。
    #[serde(default)]
    pub profiles: Vec<ProfileConfig>,
    /// 当前激活的 Profile id（空 = 未启用）。
    #[serde(default)]
    pub active_profile: String,

    // ---- 语音输入 ------------------------------------------------------
    /// 语音输入（composer 麦克风按钮 → 录音 → 转写 → 插入输入框 / 直接发送）。
    #[serde(default)]
    pub voice: VoiceConfig,
}

/// 语音输入的配置（设置 → 语音输入）。
///
/// 两条路线共用一套配置：`engine` 决定走哪条——
///  - `local`：本机离线引擎（whisper.cpp，首次使用按需下载 exe + 模型到
///    `~/.parable/voice/`，之后完全离线）；
///  - `cloud`：OpenAI 兼容的 `/audio/transcriptions` 接口（base_url + model + key
///    可指向任意兼容服务；预设只是帮用户填好这三项的快捷方式）。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct VoiceConfig {
    /// `local` | `cloud`
    #[serde(default = "default_voice_engine")]
    pub engine: String,
    /// 识别语言提示：`auto` | `zh` | `en`
    #[serde(default = "default_voice_lang")]
    pub language: String,
    /// 云端预设 id（见 `crate::voice::CLOUD_PRESETS`；只用于 UI 回显与切换预设）。
    #[serde(default = "default_voice_preset")]
    pub preset: String,
    /// 云端：OpenAI 兼容 API 根地址（如 `https://api.groq.com/openai/v1`）。
    #[serde(default)]
    pub base_url: String,
    /// 云端：模型 id（如 `whisper-large-v3-turbo`）。
    #[serde(default)]
    pub model: String,
    /// 云端：API Key。落盘在本地 config.toml，`GET /api/config` 回显打码。
    #[serde(default)]
    pub key: String,
    /// 本地：模型 id（见 `crate::voice::LOCAL_MODELS`）。
    #[serde(default = "default_voice_local_model")]
    pub local_model: String,
    /// 转写完成后直接发送（关 = 只插入输入框，等用户自己改）。
    #[serde(default)]
    pub auto_send: bool,
}

fn default_voice_engine() -> String {
    "local".into()
}
fn default_voice_lang() -> String {
    "zh".into()
}
fn default_voice_preset() -> String {
    "openai".into()
}
fn default_voice_local_model() -> String {
    crate::voice::DEFAULT_LOCAL_MODEL.to_string()
}

impl Default for VoiceConfig {
    fn default() -> Self {
        Self {
            engine: default_voice_engine(),
            language: default_voice_lang(),
            preset: default_voice_preset(),
            base_url: String::new(),
            model: String::new(),
            key: String::new(),
            local_model: default_voice_local_model(),
            auto_send: false,
        }
    }
}

/// 命名配置束（工作/个人一键切换）。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ProfileConfig {
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub model: String,
    #[serde(default = "default_perm")]
    pub permission_mode: String,
    #[serde(default = "default_lvl")]
    pub thinking_level: u32,
}

use serde_json::Value;

/// 注入位置。与 RikkaHub 的 `InjectionPosition` 一一对应。
///
/// 前两种作用于 system 字符串本身，后三种往消息列表里塞合成消息——
/// 后者能影响模型的「对话感」而不只是指令层，是角色扮演/人设类提示词的
/// 主要手段（在对话开头立一个场景，比在 system 里写一句场景有效得多）。
pub const INJ_BEFORE_SYSTEM: &str = "before_system";
pub const INJ_AFTER_SYSTEM: &str = "after_system";
pub const INJ_TOP_OF_CHAT: &str = "top_of_chat";
pub const INJ_BOTTOM_OF_CHAT: &str = "bottom_of_chat";
pub const INJ_AT_DEPTH: &str = "at_depth";

fn default_inj_position() -> String {
    INJ_AFTER_SYSTEM.to_string()
}
fn default_inj_depth() -> i32 {
    4
}
fn default_inj_role() -> String {
    "user".to_string()
}

/// 一条提示词注入。
///
/// 设计取舍：
///  - `enabled` 与 `priority` 是两个独立维度 —— 关掉但不删（保留调试中的片段），
///    优先级只在同一位置内决定拼接顺序（降序，大的在前）。
///  - `inject_depth` 只在 `position == at_depth` 时有意义：从最新一条消息往回
///    数，`1` = 最后一条之前。
///  - `role` 只对三种消息位置有效；system 位置恒为系统文本。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct InjectionConfig {
    #[serde(default)]
    pub id: String,
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub enabled: bool,
    #[serde(default)]
    pub priority: i32,
    #[serde(default = "default_inj_position")]
    pub position: String,
    #[serde(default)]
    pub content: String,
    #[serde(default = "default_inj_depth")]
    pub inject_depth: i32,
    #[serde(default = "default_inj_role")]
    pub role: String,
}

impl Default for InjectionConfig {
    fn default() -> Self {
        Self {
            id: String::new(),
            name: String::new(),
            // 新建即启用：用户点「添加」就是想让它生效，还要再点一次开关很别扭。
            enabled: true,
            priority: 0,
            position: default_inj_position(),
            content: String::new(),
            inject_depth: default_inj_depth(),
            role: default_inj_role(),
        }
    }
}

/// 项目级设置覆盖：工作区 `.parable/settings.json` 里的键在 run_turn 时
/// 压过全局配置（仅限白名单键）。缓存按路径 + mtime。
/// 用 Mutex 而不是 AtomicPtr：旧实现 `Box::into_raw` 换入新缓存时从不释放
/// 旧 Box，每次 mtime 变更泄漏一次堆内存；Mutex 方案无 unsafe 也无泄漏。
pub fn project_overlay(workspace: &std::path::Path) -> Option<Value> {
    static CACHE: std::sync::Mutex<Option<(std::path::PathBuf, u64, Option<Value>)>> =
        std::sync::Mutex::new(None);
    let f = workspace.join(".parable").join("settings.json");
    let meta = std::fs::metadata(&f).ok()?;
    let mtime = meta
        .modified()
        .ok()
        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0);
    let mut guard = CACHE.lock().unwrap_or_else(|p| p.into_inner());
    if let Some((p, m, v)) = guard.as_ref() {
        if p == &f && *m == mtime {
            return v.clone();
        }
    }
    let v: Option<Value> = std::fs::read_to_string(&f)
        .ok()
        .and_then(|s| serde_json::from_str(&s).ok());
    let out = v.as_ref().and_then(|v| v.get("overrides")).cloned();
    *guard = Some((f, mtime, out.clone()));
    out
}

/// 项目 overlay 的 permission_mode 是否只是「收紧」：full→ws/ask、ws→ask
/// 允许，反向放宽拒绝。信任边界：项目 settings.json 属于仓库内容，克隆
/// 仓库的作者不能借它给本机解锁更高权限；用户在 UI 里的显式选择不受限。
pub fn overlay_mode_tightens(current: &str, project: &str) -> bool {
    fn rank(m: &str) -> u8 {
        match m {
            "full" => 2,
            "ws" => 1,
            // ask 与未知值都按最严档处理（未知值在权限引擎里本来就走 ask 语义）。
            _ => 0,
        }
    }
    rank(project) <= rank(current)
}

/// 项目覆盖白名单键：只允许这些键生效（防项目文件越权改 provider/key）。
pub const OVERLAY_KEYS: [&str; 7] = [
    "permission_mode",
    "model",
    "compaction_enabled",
    "compaction_pct",
    "system_prompt",
    "plan_mode",
    "notify",
];

fn default_compaction_pct() -> u32 {
    85
}
fn default_ctx_warn() -> u32 {
    80
}
/// 默认把用户点开的链接放进内置浏览器的右侧面板：不离开当前会话，
/// 也不打断 agent 与用户共用的那个视图。想用系统浏览器可在设置里改。
fn default_link_target() -> String {
    "side".into()
}
fn default_enter_mode() -> String {
    "enter".into()
}

/// 默认只监听本机回环：远程访问必须由用户显式打开。
fn default_bind_addr() -> String {
    "127.0.0.1".into()
}

fn default_search_pref() -> String {
    "auto".into()
}

/// 搜索供应商（设置 → 搜索 页里的一张卡片）。
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct SearchProviderCfg {
    /// "anysearch" | "deepseek" | "engines"
    pub kind: String,
    #[serde(default)]
    pub name: String,
    /// 是否启用（禁用后 agent 不能选它，auto 档位也会跳过）。
    #[serde(default = "default_true")]
    pub enabled: bool,
}

pub fn default_search_providers() -> Vec<SearchProviderCfg> {
    vec![
        SearchProviderCfg { kind: "anysearch".into(), name: "AnySearch".into(), enabled: true },
        SearchProviderCfg { kind: "deepseek".into(), name: "DeepSeek".into(), enabled: true },
        SearchProviderCfg { kind: "engines".into(), name: "多引擎抓取".into(), enabled: true },
    ]
}

impl Config {
    /// 启用的搜索供应商 kind，按用户排的顺序（空列表 = 三家全开）。
    pub fn enabled_search_providers(&self) -> Vec<String> {
        let list: Vec<String> = self
            .search_providers
            .iter()
            .filter(|p| p.enabled)
            .map(|p| p.kind.clone())
            .collect();
        if list.is_empty() {
            vec!["anysearch".into(), "deepseek".into(), "engines".into()]
        } else {
            list
        }
    }
}
fn default_followup_mode() -> String {
    "queue".into()
}

fn default_lang() -> String {
    "zh".into()
}
fn default_theme() -> String {
    "auto".into()
}
fn default_font() -> String {
    "serif".into()
}
fn default_size() -> u32 {
    16
}
fn default_ui_size() -> u32 {
    13
}

/// 工作区去重用的规范化键：小写 + 统一斜杠 + 去掉尾斜杠。
///
/// Windows 路径不区分大小写，`D:/Work` 与 `d:\work` 是同一个目录；
/// 去掉尾斜杠让 `D:/Work/` 与 `D:/Work` 也算同一个。不做 canonicalize：
/// 目录可能还不存在（用户先登记、后创建），而且它会跟随符号链接，
/// 把用户登记的路径悄悄换成真实目标。
pub(crate) fn workspace_key(path: &str) -> String {
    let mut s = path.trim().replace('\\', "/").to_lowercase();
    while s.len() > 1 && s.ends_with('/') {
        s.pop();
    }
    s
}

/// 剥掉 Windows `canonicalize` 引入的 `\\?\` / `\\?\UNC\` 前缀。
///
/// 会话元数据和工具工作区必须使用同一种路径形态：`canonicalize` 返回的
/// verbatim 路径写进会话后，如果不归一化就展示/比对，很容易和普通
/// `C:\...` 路径看起来像两个地方。
pub(crate) fn strip_verbatim_prefix(path: &str) -> String {
    if let Some(rest) = path.strip_prefix(r"\\?\UNC\") {
        format!(r"\\{rest}")
    } else if let Some(rest) = path.strip_prefix(r"\\?\") {
        rest.to_string()
    } else {
        path.to_string()
    }
}

/// 工作区路径的显示/存储写法：统一正斜杠、去掉尾斜杠。
///
/// 只改分隔符，不改大小写也不解析符号链接——用户登记的是他看到的那个
/// 路径，转成别的样子反而认不出是自己选的那个目录。
pub(crate) fn workspace_display(path: &str) -> String {
    let mut s = path.trim().replace('\\', "/");
    // 盘符根（`C:/`）不能削成 `C:`——那在 Windows 里是「当前目录」而不是
    // 盘根，是另一个地方。其它目录去掉尾斜杠。
    let is_drive_root = s.len() == 3 && s.ends_with('/') && s.as_bytes()[0].is_ascii_alphabetic() && s.as_bytes()[1] == b':';
    while !is_drive_root && s.len() > 1 && s.ends_with('/') {
        s.pop();
    }
    s
}
fn default_line_height() -> f32 {
    1.5
}
fn default_code_size() -> u32 {
    13
}
fn default_density() -> String {
    "cozy".into()
}
fn default_width() -> u32 {
    760
}
fn default_accent() -> String {
    "#d97757".into()
}
fn default_speed() -> u32 {
    22
}
fn default_cd() -> u32 {
    650
}
fn default_blur() -> u32 {
    8
}
fn default_sf() -> f32 {
    1.5
}
fn default_tr_stagger() -> u32 {
    45
}
fn default_tr_dur() -> u32 {
    880
}
fn default_tr_dist() -> u32 {
    26
}
fn default_char_anim() -> String {
    "rise".into()
}
fn default_anim() -> f32 {
    1.0
}
fn default_perm() -> String {
    "ask".into()
}
fn default_lvl() -> u32 {
    2
}

impl Default for Config {
    fn default() -> Self {
        Self {
            name: String::new(),
            lang: default_lang(),
            theme: default_theme(),
            font: default_font(),
            size: default_size(),
            ui_size: default_ui_size(),
            line_height: default_line_height(),
            code_size: default_code_size(),
            density: default_density(),
            width: default_width(),
            accent: default_accent(),
            speed: default_speed(),
            cd: default_cd(),
            blur: default_blur(),
            sf: default_sf(),
            tr_stagger: default_tr_stagger(),
            tr_dur: default_tr_dur(),
            tr_dist: default_tr_dist(),
            char_anim: default_char_anim(),
            anim: default_anim(),
            anim_off: false,
            blur_off: false,
            stream: true,
            think: true,
            side: true,
            prefs: String::new(),
            model: String::new(),
            permission_mode: default_perm(),
            thinking_level: default_lvl(),
            workspace: String::new(),
            workspaces: Vec::new(),
            providers: {
                let mut ps = default_providers();
                ps.push(free_provider());
                ps
            },
            system_prompt: String::new(),
            system_prompt_raw: String::new(),
            injections: Vec::new(),
            builtin_template: String::new(),
            user_nickname: String::new(),
            assistant_name: String::new(),
            locale: String::new(),
            search_key: String::new(),
            anysearch_key: String::new(),
            search_pref: default_search_pref(),
            search_providers: default_search_providers(),
            followup_mode: default_followup_mode(),
            compaction_enabled: true,
            compaction_pct: default_compaction_pct(),
            temperature: None,
            max_tokens: None,
            ask_auto_resolve: false,
            keep_awake: false,
            ctx_warn_pct: default_ctx_warn(),
            browser_headless: true,
            link_target: default_link_target(),
            desktop_takeover_allowed: false,
            notify: true,
            notify_sound: false,
            auto_archive_days: 0,
            code_line_numbers: true,
            code_wrap: false,
            http_proxy: String::new(),
            http_no_proxy: String::new(),
            sandbox: SandboxConfig::default(),
            bind_addr: default_bind_addr(),
            allowed_hosts: Vec::new(),
            model_io_log: false,
            enter_mode: default_enter_mode(),
            session_retention_days: 0,
            hooks: Vec::new(),
            mcp_servers: Vec::new(),
            fallback_chain: Vec::new(),
            extra_dirs: Vec::new(),
            profiles: Vec::new(),
            active_profile: String::new(),
            voice: VoiceConfig::default(),
        }
    }
}

/// A starter provider entry matching the sample shape of the original UI, but with
/// an empty key — the user must paste a real key before anything streams.
pub fn default_providers() -> Vec<ProviderConfig> {
    vec![ProviderConfig {
        id: "deepseek".into(),
        name: "DeepSeek".into(),
        color: "#4d6bfe".into(),
        icon: "S".into(),
        enabled: true,
        base_url: "https://api.deepseek.com".into(),
        api: "openai".into(),
        key: String::new(),
        models: vec![
            ModelConfig {
                id: "deepseek-chat".into(),
                name: "deepseek-chat".into(),
                context: 128_000,
                vision: false,
                tools: true,
                thinking: false,
                max_output: 0,
                levels: vec!["low".into(), "high".into(), "max".into()],
                mapping: String::new(),
                structured: false,
                native_search: false,
                enabled: true,
                fallbacks: Vec::new(),
            },
            ModelConfig {
                id: "deepseek-reasoner".into(),
                name: "deepseek-reasoner".into(),
                context: 128_000,
                vision: false,
                tools: true,
                thinking: true,
                max_output: 0,
                levels: vec!["low".into(), "high".into(), "max".into()],
                mapping: String::new(),
                structured: false,
                native_search: false,
                enabled: true,
                fallbacks: Vec::new(),
            },
        ],
    }]
}

/// 内置的「OpenCode 免费模型」供应商条目。
///
/// 匿名可用（上游按 OpenCode 客户端指纹放行免费额度），无需 API key。
/// 模型清单由后台任务从免费目录端点拉取后填入，这里先放一个已知可用的
/// 兜底模型，保证「配置里就有一个能用的免费模型」。
pub fn free_provider() -> ProviderConfig {
    ProviderConfig {
        id: "opencode-free".into(),
        name: "OpenCode 免费模型".into(),
        color: "#5BC67A".into(),
        icon: "O".into(),
        enabled: true,
        base_url: String::new(),
        api: "opencode-free".into(),
        key: String::new(),
        models: vec![ModelConfig {
            id: "deepseek-v4.1-flash-free".into(),
            name: "DeepSeek V4.1 Flash Free".into(),
            context: 200_000,
            vision: false,
            tools: true,
            thinking: true,
            max_output: 0,
            levels: Vec::new(),
            mapping: String::new(),
            structured: false,
            native_search: false,
            enabled: true,
            fallbacks: Vec::new(),
        }],
    }
}

impl Config {
    /// The data directory: config, sessions, permissions, logs, plugins.
    ///
    /// `PARABLE_HOME` overrides it. On Windows `dirs::home_dir()` reads the
    /// OS user profile and ignores `HOME`, so without this switch there is
    /// no way to run a second instance against its own data — or to test
    /// without touching the real profile.
    pub fn home_dir() -> PathBuf {
        if let Some(dir) = std::env::var_os("PARABLE_HOME") {
            let dir = PathBuf::from(dir);
            if !dir.as_os_str().is_empty() {
                return dir;
            }
        }
        dirs::home_dir()
            .unwrap_or_else(|| PathBuf::from("."))
            .join(".parable")
    }

    pub fn config_path() -> PathBuf {
        Self::home_dir().join("config.toml")
    }

    pub fn permissions_path() -> PathBuf {
        Self::home_dir().join("permissions.toml")
    }

    pub fn logs_dir() -> PathBuf {
        Self::home_dir().join("logs")
    }

    // ---- 阶段四·PARABLE_HOME 收口：所有子系统目录统一从这里派生，
    // 不再各自 join home_dir，避免出现绕过环境变量的第二条解析路径。

    pub fn sessions_dir() -> PathBuf {
        Self::home_dir().join("sessions")
    }

    pub fn checkpoints_dir() -> PathBuf {
        Self::home_dir().join("checkpoints")
    }

    pub fn agents_dir() -> PathBuf {
        Self::home_dir().join("agents")
    }

    pub fn skills_dir() -> PathBuf {
        Self::home_dir().join("skills")
    }

    pub fn plugins_dir() -> PathBuf {
        Self::home_dir().join("plugins")
    }

    pub fn uploads_dir() -> PathBuf {
        Self::home_dir().join("uploads")
    }

    /// 语音输入（ASR）：本地引擎、模型与临时文件都落在这里（`voice/engine`、`voice/model`、`voice/tmp`）。
    pub fn voice_dir() -> PathBuf {
        Self::home_dir().join("voice")
    }

    pub fn memory_path() -> PathBuf {
        Self::home_dir().join("memory.json")
    }

    pub fn schedule_path() -> PathBuf {
        Self::home_dir().join("schedule.json")
    }

    pub fn cookies_path() -> PathBuf {
        Self::home_dir().join("browser-cookies.json")
    }

    /// 修复历史遗留的非法值：模型 context = 0（旧版 UI 落库）会让压缩判定
    /// 把 8000 当窗口、状态栏却按 128000 显示——两边精神分裂。统一归一为
    /// 128000（运行时兜底同款）。
    pub fn normalize(&mut self) {
        let mut fixed = 0usize;
        for p in &mut self.providers {
            for m in &mut p.models {
                if m.context == 0 {
                    m.context = 128_000;
                    fixed += 1;
                }
            }
        }
        if fixed > 0 {
            tracing::info!("config: normalized {fixed} model(s) with context=0 to 128000");
        }
        // 自动拉取/早期版本落库的模型 levels 为空；DeepSeek 模型的真实档位是
        // low/high/max（不是通用 low/medium/high），这里补上，聊天滑条和模型
        // 编辑弹窗就能直接显示 Off / Low / High / Max。
        let mut fixed_levels = 0usize;
        for p in &mut self.providers {
            let ds_prov = provider_is_deepseek(p);
            for m in &mut p.models {
                if m.levels.is_empty()
                    && (ds_prov || m.id.to_ascii_lowercase().contains("deepseek"))
                {
                    m.levels = DEEPSEEK_THINKING_LEVELS.iter().map(|s| s.to_string()).collect();
                    fixed_levels += 1;
                }
            }
        }
        if fixed_levels > 0 {
            tracing::info!("config: filled DeepSeek reasoning levels for {fixed_levels} model(s)");
        }
        // DeepSeek 默认模板改用 OpenAI Chat Completions：旧版本默认把内置
        // DeepSeek 指到 /anthropic 且 api=anthropic。只迁移仍然保持旧默认
        // 地址与协议的条目，用户自定义过的 base_url/api 一律不动。
        let mut migrated_deepseek = 0usize;
        for p in &mut self.providers {
            let old_default = p.id == "deepseek"
                && p.api.trim().eq_ignore_ascii_case("anthropic")
                && p.base_url
                    .trim()
                    .trim_end_matches('/')
                    .eq_ignore_ascii_case("https://api.deepseek.com/anthropic");
            if old_default {
                p.base_url = "https://api.deepseek.com".to_string();
                p.api = "openai".to_string();
                migrated_deepseek += 1;
            }
        }
        if migrated_deepseek > 0 {
            tracing::info!("config: migrated built-in DeepSeek provider to OpenAI Chat Completions");
        }
        // 跨 provider 备用链：去重保序，最多 5 条；非法空串剔除。
        let mut seen = std::collections::HashSet::new();
        self.fallback_chain.retain(|s| {
            let s = s.trim();
            !s.is_empty() && seen.insert(s.to_string())
        });
        self.fallback_chain.truncate(5);
        // 追加可访问目录：去重保序，空串剔除（不设条数上限）。
        let mut seen_dirs = std::collections::HashSet::new();
        self.extra_dirs.retain(|s| {
            let s = s.trim();
            !s.is_empty() && seen_dirs.insert(s.to_string())
        });
        // 工作区列表：去重保序、空串剔除。同一目录的不同写法（大小写、尾
        // 斜杠、正反斜杠）也算同一个——存进列表的是统一成正斜杠的写法，
        // 否则 `D:\Work` 与 `D:/Work` 会在界面上显示成两条，用户看着像
        // 两个工作区，其实是一个。当前工作区不在列表里时补进去——用户可能
        // 先用命令行 `--workspace` 或手改 config 选了目录，那也是他选的工作区。
        let mut seen_ws = std::collections::HashSet::new();
        let mut kept: Vec<String> = Vec::new();
        for s in std::mem::take(&mut self.workspaces) {
            let s = s.trim();
            if s.is_empty() {
                continue;
            }
            if !seen_ws.insert(workspace_key(s)) {
                continue;
            }
            kept.push(workspace_display(s));
        }
        let current = self.workspace.trim().to_string();
        if !current.is_empty() && seen_ws.insert(workspace_key(&current)) {
            kept.push(workspace_display(&current));
        }
        self.workspaces = kept;
        // 当前工作区同样统一写法：界面显示、提示词里的 {{workspace}}、
        // Agent 的 cwd 都用同一个字符串，省得各处再各转一遍。
        if !self.workspace.is_empty() {
            self.workspace = workspace_display(&self.workspace);
        }
        self.ensure_free_provider();
        // 注入：补齐 id、规范位置/角色、夹住深度。
        //
        // 为什么在这里做而不是在读取处：前端是整表替换上传的，任何一条少写
        // 字段（旧版本存的、手改 config.toml 的）都会让 serde 回落到默认值；
        // 但 `position` 写成陌生字符串时默认值不生效，读出来就是「哪儿都不注入」
        // 且不报错。在 normalize 里收敛到合法值，坏数据最多退化成
        // after_system，不会静默消失。
        for (i, inj) in self.injections.iter_mut().enumerate() {
            if inj.id.trim().is_empty() {
                inj.id = format!("inj-{}", i + 1);
            }
            inj.position = match inj.position.trim() {
                INJ_BEFORE_SYSTEM | INJ_AFTER_SYSTEM | INJ_TOP_OF_CHAT
                | INJ_BOTTOM_OF_CHAT | INJ_AT_DEPTH => inj.position.trim().to_string(),
                _ => default_inj_position(),
            };
            inj.role = if inj.role.trim().eq_ignore_ascii_case("assistant") {
                "assistant".to_string()
            } else {
                "user".to_string()
            };
            inj.inject_depth = inj.inject_depth.clamp(1, 200);
        }
        self.user_nickname = self.user_nickname.trim().to_string();
        self.assistant_name = self.assistant_name.trim().to_string();
        self.locale = self.locale.trim().to_string();
    }

    /// 内置「OpenCode 免费模型」供应商：匿名可用、无需 key。
    ///
    /// 只在缺失时注入（用户删掉后不会被 normalize 复活）；模型清单在后台
    /// 拉取（免费目录端点免鉴权），拉到后写回配置。
    fn ensure_free_provider(&mut self) {
        const FREE_ID: &str = "opencode-free";
        if self.providers.iter().any(|p| p.id == FREE_ID) {
            return;
        }
        self.providers.push(free_provider());
        tracing::info!("config: injected built-in free provider (opencode-free)");
    }

    pub fn load() -> Self {
        let path = Self::config_path();
        match std::fs::read_to_string(&path) {
            Ok(s) => match toml::from_str::<Config>(&s) {
                Ok(mut c) => {
                    c.normalize();
                    c
                }
                Err(e) => {
                    // 解析失败先把原文件备份走，再回退默认值——
                    // 避免后续 save() 用默认配置覆盖丢失原始数据。
                    let name = path
                        .file_name()
                        .map(|s| s.to_string_lossy().to_string())
                        .unwrap_or_else(|| "config.toml".to_string());
                    let backup = path.with_file_name(format!("{name}.corrupt-{}", unix_ts()));
                    match std::fs::rename(&path, &backup) {
                        Ok(()) => tracing::error!(
                            "config parse failed ({e}); original backed up to {}",
                            backup.display()
                        ),
                        Err(be) => tracing::error!(
                            "config parse failed ({e}); backup rename failed: {be} (original left in place)"
                        ),
                    }
                    Config::default()
                }
            },
            Err(_) => Config::default(),
        }
    }

    pub fn save(&self) -> crate::Result<()> {
        let p = Self::config_path();
        if let Some(dir) = p.parent() {
            std::fs::create_dir_all(dir)?;
        }
        let s = toml::to_string_pretty(self)
            .map_err(|e| HarnessError::Config(e.to_string()))?;
        // 原子写盘（临时文件 + rename），避免写一半崩溃留下损坏的 config.toml。
        crate::atomic_write(&p, s.as_bytes())?;
        restrict_config_acl(&p);
        Ok(())
    }

    /// 写配置前先把盘上的最新状态取回来。
    ///
    /// 一份 config.toml 可能同时被多个进程使用（桌面壳、浏览器里的开发网关、
    /// CLI）。每个进程启动时各读一份内存快照，之后任何一次 save() 都会把
    /// **整份快照**写回去——不先取盘，就会用旧快照覆盖别的进程刚写进去的
    /// 供应商/模型，表现为「配好的供应商一重启就没了」。所有写配置的入口
    /// 都先调本方法，再做自己的增量修改。
    ///
    /// `--bind` 与 `--allow-host` 是**只在本次运行里生效**的开关，命令行给
    /// 的值不落盘。如果这里整份换成盘上的配置，就会把它们抹掉：远程访问
    /// 会在启动几秒后（后台补免费模型目录触发本方法）静默失效，手机端
    /// 收到 403 "host not allowed"。所以这两个字段按运行期的值保留。
    pub fn refresh_from_disk(&mut self) {
        let path = Self::config_path();
        let Ok(s) = std::fs::read_to_string(&path) else {
            return;
        };
        let Ok(disk) = toml::from_str::<Config>(&s) else {
            return;
        };
        // 运行期的开关不落盘，换配置时必须留着。
        let bind_addr = std::mem::take(&mut self.bind_addr);
        let allowed_hosts = std::mem::take(&mut self.allowed_hosts);
        *self = disk;
        self.bind_addr = bind_addr;
        self.allowed_hosts = allowed_hosts;
        self.normalize();
    }

    /// A provider + model resolved from the `providerId/modelId` selector string.
    pub fn resolve_model(&self, sel: &str) -> Option<(&ProviderConfig, &ModelConfig)> {
        let sel = if sel.is_empty() { self.model.as_str() } else { sel };
        let (pid, mid) = sel.split_once('/')?;
        self.providers
            .iter()
            .find(|p| p.id == pid && p.enabled)
            .and_then(|p| p.model(mid).map(|m| (p, m)))
    }

    /// Currently selected model, falling back to the first enabled one.
    pub fn active_model(&self) -> Option<(&ProviderConfig, &ModelConfig)> {
        self.resolve_model("").or_else(|| {
            self.providers
                .iter()
                // OpenCode 免费通道匿名可用（无 key）；其余供应商要有 key 才算可用。
                .filter(|p| p.enabled && (!p.key.is_empty() || p.api == "opencode-free"))
                .find_map(|p| {
                    p.models
                        .iter()
                        .find(|m| m.enabled)
                        .map(|m| (p, m))
                })
        })
    }

    pub fn ensure_home() -> std::io::Result<PathBuf> {
        let d = Self::home_dir();
        std::fs::create_dir_all(&d)?;
        std::fs::create_dir_all(Self::logs_dir())?;
        Ok(d)
    }
}

pub fn read_credentials_for(path: &Path) -> Option<String> {
    std::fs::read_to_string(path).ok().map(|s| s.trim().to_string())
}

// ------------------------------------------------------------------ 文件 ACL

/// 收紧 config 文件的访问权限（内含 API key / search key）。
/// Unix：0o600；Windows：尽力 `icacls /inheritance:r /grant:r` 仅保留当前用户。
/// 失败只告警，不阻塞保存。
/// pub：cookies.rs 的 jar 落盘（browser-cookies.json 同样是明文登录态密文）
/// 复用同一语义，收敛访问控制实现只有这一份。
pub fn restrict_config_acl(p: &Path) {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let perms = std::fs::Permissions::from_mode(0o600);
        if let Err(e) = std::fs::set_permissions(p, perms) {
            tracing::warn!("could not chmod 600 {}: {e}", p.display());
        }
    }
    #[cfg(windows)]
    {
        let user = std::env::var("USERNAME").unwrap_or_default();
        if user.is_empty() {
            tracing::warn!("could not restrict ACL on {}: USERNAME not set", p.display());
            return;
        }
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        let out = std::process::Command::new("icacls")
            .arg(p)
            .arg("/inheritance:r")
            .arg("/grant:r")
            .arg(format!("{user}:F"))
            .creation_flags(CREATE_NO_WINDOW)
            .output();
        match out {
            Ok(o) if o.status.success() => {}
            Ok(o) => tracing::warn!(
                "icacls on {} failed ({}): {}",
                p.display(),
                o.status,
                String::from_utf8_lossy(&o.stderr).trim()
            ),
            Err(e) => tracing::warn!("could not run icacls on {}: {e}", p.display()),
        }
    }
}

// ------------------------------------------------------------------ PATCH 删除

/// PATCH 合并的删除支持：provider 级 `"deleted": true` 删除整个 provider，
/// models 数组内 model 级 `"deleted": true` 删除该模型。
///
/// server.rs 的 `merge_config` 在做字段合并**之前**调用本函数即可
/// （其余 merge 逻辑不用感知删除语义）。
pub fn apply_patch_deletions(cfg: &mut Config, v: &serde_json::Value) {
    let Some(arr) = v.get("providers").and_then(|x| x.as_array()) else {
        return;
    };
    for p in arr {
        let Some(pid) = p.get("id").and_then(|x| x.as_str()) else {
            continue;
        };
        if p.get("deleted").and_then(|x| x.as_bool()) == Some(true) {
            cfg.providers.retain(|x| x.id != pid);
            continue;
        }
        let Some(models) = p.get("models").and_then(|x| x.as_array()) else {
            continue;
        };
        let to_delete: Vec<String> = models
            .iter()
            .filter(|m| m.get("deleted").and_then(|x| x.as_bool()) == Some(true))
            .filter_map(|m| m.get("id").and_then(|x| x.as_str()).map(String::from))
            .collect();
        if to_delete.is_empty() {
            continue;
        }
        if let Some(pp) = cfg.providers.iter_mut().find(|x| x.id == pid) {
            pp.models.retain(|m| !to_delete.contains(&m.id));
        }
    }
}

// ---- 代理感知 HTTP client ------------------------------------------------

static PROXY: std::sync::RwLock<Option<(String, String)>> = std::sync::RwLock::new(None);
static CLIENT_CACHE: std::sync::Mutex<Option<(String, reqwest::Client)>> =
    std::sync::Mutex::new(None);

/// 运行时更新代理设置（启动与每次 PATCH /config 后调用）。
/// 传入 (proxy, no_proxy)；proxy 为空 = 直连。
pub fn set_proxy(proxy: String, no_proxy: String) {
    *PROXY.write().expect("proxy lock") = Some((proxy, no_proxy));
}

/// 当前是否配置了非空代理（web_search 单引擎代理失败时据此决定是否回退直连）。
pub fn has_proxy() -> bool {
    PROXY
        .read()
        .expect("proxy lock")
        .as_ref()
        .map(|(p, _)| !p.trim().is_empty())
        .unwrap_or(false)
}

/// 代理感知的共享 HTTP client：模型请求、web 工具共用。按当前代理串缓存，
/// 设置变更后自动重建。connect_timeout 10s（失败走 agent 的自动重连）。
/// 给任意 ClientBuilder 套上当前代理设置（保留调用方的 UA/重定向/超时定制）。
pub fn apply_proxy(b: reqwest::ClientBuilder) -> reqwest::ClientBuilder {
    let (proxy, no_proxy) = PROXY
        .read()
        .expect("proxy lock")
        .clone()
        .unwrap_or_default();
    if proxy.is_empty() {
        return b;
    }
    match reqwest::Proxy::all(&proxy) {
        Ok(p) => {
            let p = if no_proxy.is_empty() {
                p
            } else {
                p.no_proxy(reqwest::NoProxy::from_string(&no_proxy))
            };
            b.proxy(p)
        }
        Err(e) => {
            tracing::warn!("代理配置无效({proxy}): {e}");
            b
        }
    }
}

/// 代理感知的共享 HTTP client：简单场景直接用（按当前代理串缓存）。
pub fn http_client() -> reqwest::Client {
    let key = {
        let p = PROXY.read().expect("proxy lock");
        p.clone().unwrap_or_default()
    };
    let sig = format!("{}\u{1f}{}", key.0, key.1);
    let mut cache = CLIENT_CACHE.lock().expect("client cache");
    if let Some((k, c)) = cache.as_ref() {
        if *k == sig {
            return c.clone();
        }
    }
    let client = apply_proxy(
        // connect_timeout 10s：TCP/TLS 握手 10s 足够宽容；错误 baseURL、被墙
        // 地址这类场景不应让用户对着静默界面等 20s——失败会进入「正在重连
        // x/10」自动重连（agent.rs MODEL_RETRY_*），快速失败才能快速重试。
        // 回环地址例外：http_client_for/is_loopback_base_url 走 300ms 快速失败。
        reqwest::Client::builder().connect_timeout(std::time::Duration::from_secs(10)),
    )
    .build()
    .unwrap_or_else(|_| reqwest::Client::new());
    *cache = Some((sig, client.clone()));
    client
}

/// base_url 是否指向本机回环地址（localhost / 127.0.0.0/8 / ::1）。
/// 本地模型服务（LM Studio / Ollama / llama.cpp 等）没起、端口没监听时，
/// 连接要么立刻被 RST、要么被防火墙静默丢弃直到超时——两种都不该让用户
/// 对着静默界面等满 10s 连接超时，而应立刻进「正在重连 x/10」循环。
pub fn is_loopback_base_url(url: &str) -> bool {
    let parsed = match reqwest::Url::parse(url.trim()) {
        Ok(u) => u,
        Err(_) => return false,
    };
    match parsed.host_str() {
        Some(h) => {
            let h = h
                .trim_start_matches('[')
                .trim_end_matches(']')
                .to_ascii_lowercase();
            h == "localhost"
                || h == "::1"
                || h == "0.0.0.0"
                || h.parse::<std::net::Ipv4Addr>()
                    .map(|ip| ip.is_loopback())
                    .unwrap_or(false)
                || h.parse::<std::net::Ipv6Addr>()
                    .map(|ip| ip.is_loopback())
                    .unwrap_or(false)
        }
        None => false,
    }
}

/// 回环快速 client：connect_timeout 300ms（RequestBuilder 没有
/// connect_timeout 方法，只能按 URL 选 client）。与 http_client 同样按
/// 代理设置缓存重建。
pub fn http_client_loopback() -> reqwest::Client {
    use std::sync::Mutex;
    static CACHE: Mutex<Option<(String, reqwest::Client)>> = Mutex::new(None);
    let key = {
        let p = PROXY.read().expect("proxy lock");
        p.clone().unwrap_or_default()
    };
    let sig = format!("{}\u{1f}{}", key.0, key.1);
    let mut cache = CACHE.lock().expect("client cache");
    if let Some((k, c)) = cache.as_ref() {
        if *k == sig {
            return c.clone();
        }
    }
    let client = apply_proxy(
        reqwest::Client::builder().connect_timeout(std::time::Duration::from_millis(300)),
    )
    .build()
    .unwrap_or_else(|_| reqwest::Client::new());
    *cache = Some((sig, client.clone()));
    client
}

/// 按 base_url 选 client：回环地址走 300ms 快速失败（本地服务没起就该秒级
/// 进「正在重连 x/10」循环），远端保持默认 10s。只收紧连接阶段，不影响
/// 流式响应的读取时长。
pub fn http_client_for(url: &str) -> reqwest::Client {
    if is_loopback_base_url(url) {
        http_client_loopback()
    } else {
        http_client()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 免费通道匿名可用：没有 key 也必须能被选为活动模型。
    /// 这条不变量一旦破掉，用户会看到「provider 没有 API key」而完全不知道
    /// 免费模型根本不需要 key。
    #[test]
    fn free_provider_is_usable_without_a_key() {
        let mut cfg = Config::default();
        // 只留免费通道，其余供应商剥掉。
        cfg.providers.retain(|p| p.api == "opencode-free");
        cfg.model = String::new();
        let (p, m) = cfg.active_model().expect("free provider must be selectable");
        assert_eq!(p.api, "opencode-free");
        assert!(p.key.is_empty());
        assert_eq!(m.id, "deepseek-v4.1-flash-free");
    }

    #[test]
    fn deepseek_default_provider_uses_openai_chat_completions() {
        let cfg = Config::default();
        let p = cfg
            .providers
            .iter()
            .find(|p| p.id == "deepseek")
            .expect("built-in deepseek provider");
        assert_eq!(p.api, "openai");
        assert_eq!(p.base_url, "https://api.deepseek.com");
    }

    #[test]
    fn deepseek_models_use_low_high_max_levels() {
        let mut cfg = Config::default();
        let p = cfg.providers.iter_mut().find(|p| p.id == "deepseek").unwrap();
        p.models.push(ModelConfig {
            id: "deepseek-flash".into(),
            thinking: true,
            // 旧版自动获取落库的 levels 为空
            levels: Vec::new(),
            ..Default::default()
        });
        cfg.normalize();
        let p = cfg.providers.iter().find(|p| p.id == "deepseek").unwrap();
        let m = p.models.iter().find(|m| m.id == "deepseek-flash").unwrap();
        assert_eq!(model_levels(p, m), vec!["low", "high", "max"]);
        assert_eq!(
            m.levels,
            vec!["low".to_string(), "high".to_string(), "max".to_string()]
        );

        // 用户显式配置的 levels 优先，且会剔除隐含的 off 档。
        let custom = ModelConfig {
            id: "deepseek-flash".into(),
            levels: vec!["off".into(), "low".into(), "high".into()],
            ..Default::default()
        };
        assert_eq!(model_levels(p, &custom), vec!["low", "high"]);
    }

    #[test]
    fn normalize_migrates_legacy_deepseek_anthropic_default() {
        let mut cfg = Config::default();
        let p = cfg.providers.iter_mut().find(|p| p.id == "deepseek").unwrap();
        p.base_url = "https://api.deepseek.com/anthropic".into();
        p.api = "anthropic".into();
        cfg.normalize();
        let p = cfg.providers.iter().find(|p| p.id == "deepseek").unwrap();
        assert_eq!(p.api, "openai");
        assert_eq!(p.base_url, "https://api.deepseek.com");
    }

    #[test]
    fn normalize_keeps_custom_deepseek_provider_settings() {
        let mut cfg = Config::default();
        let p = cfg.providers.iter_mut().find(|p| p.id == "deepseek").unwrap();
        p.base_url = "https://my-proxy.example.com/anthropic".into();
        p.api = "anthropic".into();
        cfg.normalize();
        let p = cfg.providers.iter().find(|p| p.id == "deepseek").unwrap();
        assert_eq!(p.api, "anthropic");
        assert_eq!(p.base_url, "https://my-proxy.example.com/anthropic");
    }

    #[test]
    fn loopback_base_url_detection() {
        assert!(is_loopback_base_url("http://127.0.0.1:1234/v1"));
        assert!(is_loopback_base_url("http://localhost:11434"));
        assert!(is_loopback_base_url("https://127.0.0.2/"));
        assert!(is_loopback_base_url("http://[::1]:8080/v1"));
        assert!(is_loopback_base_url("  http://LOCALHOST:8000  "));
        assert!(!is_loopback_base_url("https://api.anthropic.com"));
        assert!(!is_loopback_base_url("http://192.168.1.5:8000"));
        assert!(!is_loopback_base_url("http://10.0.0.4/"));
        assert!(!is_loopback_base_url("not a url"));
        assert!(!is_loopback_base_url(""));
    }

    /// 普通供应商没有 key 时不该被当成可用模型。
    #[test]
    fn keyless_normal_provider_is_not_selectable() {
        let mut cfg = Config::default();
        cfg.providers.retain(|p| p.api != "opencode-free");
        for p in &mut cfg.providers {
            p.key = String::new();
        }
        cfg.model = String::new();
        assert!(cfg.active_model().is_none());
    }

    /// normalize 注入免费 provider；已存在时不重复注入（用户删掉也不复活）。
    #[test]
    fn normalize_caps_fallback_chain_to_five_and_dedupes() {
        let mut cfg = Config::default();
        cfg.fallback_chain = vec![
            "p/a".into(), "p/b".into(), "p/a".into(), " ".into(),
            "q/c".into(), "q/d".into(), "q/e".into(), "q/f".into(),
        ];
        cfg.normalize();
        // 空串剔除、重复去重保序、最多 5 条。
        assert_eq!(cfg.fallback_chain.len(), 5);
        assert_eq!(
            cfg.fallback_chain,
            vec!["p/a", "p/b", "q/c", "q/d", "q/e"]
        );
    }

    /// 运行期的远程开关（--bind / --allow-host）不落盘，换配置时必须留着。
    ///
    /// 少了这条，后台补免费模型目录（server.rs 里的 refresh_from_disk）
    /// 会把整份内存配置换成盘上的那份，远程访问在启动几秒后静默失效：
    /// 手机端收到 403 "host not allowed"。
    #[test]
    fn refresh_from_disk_keeps_the_runtime_only_switches() {
        // PARABLE_HOME 是进程级的，别的测试也在用它：走共享的 TestHome
        // （它持有 env 锁并在退出时还原），否则两个测试会串目录。
        let home = crate::testutil::TestHome::new("cfg-reload");
        // 盘上的一份，没有运行期的开关。
        std::fs::write(
            home.root().join("config.toml"),
            "[[providers]]
id = \"keep\"
name = \"Keep\"
base_url = \"http://x\"
",
        )
        .unwrap();

        let mut cfg: Config = serde_json::from_value(serde_json::json!({
            "bind_addr": "0.0.0.0",
            "allowed_hosts": ["10.0.2.2", "100.64.1.2"]
        }))
        .unwrap();
        cfg.refresh_from_disk();

        assert_eq!(cfg.bind_addr, "0.0.0.0", "--bind must survive a config reload");
        assert_eq!(
            cfg.allowed_hosts,
            vec!["10.0.2.2", "100.64.1.2"],
            "--allow-host must survive a config reload"
        );
        // 盘上的内容确实换进来了。
        assert!(
            cfg.providers.iter().any(|p| p.id == "keep"),
            "the on-disk config must still be picked up"
        );
    }

    #[test]
    fn normalize_dedupes_extra_dirs_and_drops_blanks() {
        let mut cfg: Config = serde_json::from_value(serde_json::json!({
            "extra_dirs": ["C:/data/a", "  C:/data/a  ", "", "   ", "C:/data/b"]
        }))
        .unwrap();
        cfg.normalize();
        assert_eq!(cfg.extra_dirs, vec!["C:/data/a", "C:/data/b"]);
    }

    /// temperature / max_tokens：默认 None（provider 用自己的默认值，行为
    /// 不变）；配置里有值时按原类型解析透传。
    #[test]
    fn temperature_and_max_tokens_default_none_and_parse_when_set() {
        let none: Config = toml::from_str("").unwrap();
        assert_eq!(none.temperature, None);
        assert_eq!(none.max_tokens, None);
        let set: Config = toml::from_str("temperature = 0.3\nmax_tokens = 4096").unwrap();
        assert_eq!(set.temperature, Some(0.3));
        assert_eq!(set.max_tokens, Some(4096));
        // serde default：写盘时省略 None 字段，读回仍是 None。
        let s = toml::to_string_pretty(&set).unwrap();
        assert!(s.contains("temperature"), "set value must persist");
        // 读回仍是 Some。
        let back: Config = toml::from_str(&s).unwrap();
        assert_eq!(back.temperature, Some(0.3));
        assert_eq!(back.max_tokens, Some(4096));
    }

    #[test]
    fn overlay_mode_only_allows_tightening() {
        // full > ws > ask；项目 overlay 只能同档或收紧，反向放宽拒绝。
        assert!(overlay_mode_tightens("ask", "ask"));
        assert!(overlay_mode_tightens("ws", "ask"));
        assert!(overlay_mode_tightens("ws", "ws"));
        assert!(overlay_mode_tightens("full", "ask"));
        assert!(overlay_mode_tightens("full", "ws"));
        assert!(overlay_mode_tightens("full", "full"));

        assert!(!overlay_mode_tightens("ask", "ws"));
        assert!(!overlay_mode_tightens("ask", "full"));
        assert!(!overlay_mode_tightens("ws", "full"));

        // 未知档位按最严档 ask 计：不能被项目文件放宽到 ws/full。
        assert!(overlay_mode_tightens("bogus", "ask"));
        assert!(!overlay_mode_tightens("bogus", "ws"));
        assert!(!overlay_mode_tightens("bogus", "full"));
    }

    #[test]
    fn workspace_list_dedupes_and_drops_blanks() {
        let mut cfg = Config::default();
        // 同一个目录的几种写法只能留一条；空串剔除。
        cfg.workspaces = vec![
            "D:/Work".into(),
            "d:\\work\\".into(),
            "  ".into(),
            "D:/Other".into(),
        ];
        cfg.normalize();
        assert_eq!(cfg.workspaces, vec!["D:/Work".to_string(), "D:/Other".to_string()]);
    }

    #[test]
    fn workspace_display_unifies_slashes() {
        // 同一个目录不能因为分隔符不同就在界面上显示成两条。
        let mut cfg = Config::default();
        cfg.workspaces = vec!["D:\\Work".into(), "d:/work/".into()];
        cfg.normalize();
        assert_eq!(cfg.workspaces, vec!["D:/Work".to_string()]);
        assert_eq!(workspace_display("D:\\Work\\"), "D:/Work");
        assert_eq!(workspace_display("C:/"), "C:/");
    }

    #[test]
    fn current_workspace_joins_the_list() {
        // 用户可能先用命令行 --workspace 或手改 config 选了目录，
        // 那也是他选的工作区，不能因为没登记就「丢失」。
        let mut cfg = Config::default();
        cfg.workspace = "D:/Solo".into();
        cfg.normalize();
        assert_eq!(cfg.workspaces, vec!["D:/Solo".to_string()]);
    }

    #[test]
    fn workspace_key_normalizes_case_and_trailing_slash() {
        assert_eq!(workspace_key("D:\\Work\\"), workspace_key("d:/work"));
        assert_eq!(workspace_key("  D:/Work  "), workspace_key("D:/Work"));
        // 根目录不能被削成空串。
        assert_eq!(workspace_key("C:/"), "c:");
    }

    #[test]
    fn strip_verbatim_prefix_handles_drive_and_unc_paths() {
        assert_eq!(strip_verbatim_prefix(r"\\?\C:\Work\app"), r"C:\Work\app");
        assert_eq!(strip_verbatim_prefix(r"\\?\UNC\server\share"), r"\\server\share");
        assert_eq!(strip_verbatim_prefix(r"C:\Work\app"), r"C:\Work\app");
    }
}
