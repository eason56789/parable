//! 本模块由 `server.rs` 拆分而来：只放 HTTP handler 与它们的请求/响应类型。
//! 鉴权已由 `crate::server::auth_guard` 在路由层统一完成，这里不再各自校验 token。

use crate::server::*;


/// 语音输入 key 回显打码：与 providers 同款 `mask_key`；`hasKey` 由掩码是否非空推导。
/// 抽成纯函数便于在不构造 `SharedState` 的前提下直接测 handler 侧语义。
fn mask_voice_entry(vc: &mut Value) {
    let masked = vc.get("key").and_then(|x| x.as_str()).map(mask_key).unwrap_or_default();
    let has = !masked.is_empty();
    vc["key"] = json!(masked);
    vc["hasKey"] = json!(has);
}

pub(crate) async fn get_config(State(state): State<SharedState>) -> Response {
    let cfg = state.config.read().await;
    // 历史遗留值在回显侧也归一（让 UI 立即看到正确 context）

    let mut v = serde_json::to_value(&*cfg).unwrap_or_default();
    // Never hand the raw API keys to the UI.
    if let Some(arr) = v.get_mut("providers").and_then(|p| p.as_array_mut()) {
        for p in arr {
            let masked = p.get("key").and_then(|x| x.as_str()).map(mask_key);
            if let Some(m) = masked {
                let has = !m.is_empty();
                p["key"] = json!(m);
                p["hasKey"] = json!(has);
            }
        }
    }
    if let Some(k) = v.get_mut("search_key") {
        let masked = k.as_str().map(mask_key).unwrap_or_default();
        let has = !masked.is_empty();
        *k = json!(masked);
        v["hasSearchKey"] = json!(has);
    }
    if let Some(k) = v.get_mut("anysearch_key") {
        let masked = k.as_str().map(mask_key).unwrap_or_default();
        let has = !masked.is_empty();
        *k = json!(masked);
        v["hasAnySearchKey"] = json!(has);
    }
    // 语音输入：云端 / DeepSeek 的 API Key 回显打码（写回侧同 providers 规则：
    // 带 `…`/`•` 掩码标记的值不覆盖真值）。
    if let Some(vc) = v.get_mut("voice") {
        mask_voice_entry(vc);
    }
    // P3：MCP 服务器的 env / headers value 常含令牌（npx 的 API key、http 传
    // 输的鉴权头），回显同样打码。写回侧由 merge_config 的 mask 标记规则兜底
    // （含 `…`/`•` 的值不覆盖真值），masked echo 不会落盘。
    if let Some(servers) = v.get_mut("mcp_servers").and_then(|s| s.as_array_mut()) {
        for s in servers {
            for field in ["env", "headers"] {
                if let Some(pairs) = s.get_mut(field).and_then(|x| x.as_array_mut()) {
                    for pair in pairs.iter_mut() {
                        if let Some(val) = pair.get(1).and_then(|x| x.as_str()).map(mask_key) {
                            pair[1] = json!(val);
                        }
                    }
                }
            }
        }
    }
    Json(v).into_response()
}

pub(crate) async fn patch_config(
    State(state): State<SharedState>,
    Json(v): Json<Value>,
) -> Response {
    let mut cfg = state.config.write().await;
    // 别的进程可能刚改过配置（桌面壳 + 浏览器开发网关共用一份 config.toml）：
    // 先取盘上最新状态再合并本次 PATCH，否则旧快照落盘会把对方新增的
    // 供应商整段抹掉——这就是「重启后配置好的供应商消失」的根因。
    cfg.refresh_from_disk();
    // 先处理删除标记({id, deleted:true}),再做字段合并。
    crate::config::apply_patch_deletions(&mut cfg, &v);
    merge_config(&mut cfg, &v);
    // 历史遗留非法值归一（如 context=0），写盘前统一修复
    cfg.normalize();
    // 浏览器无头开关即时生效（切到可见/无头都重建实例）
    state
        .agent
        .computer
        .set_headless(cfg.browser_headless)
        .await;
    // 代理设置即时生效（下次请求用新 client）
    crate::config::set_proxy(cfg.http_proxy.clone(), cfg.http_no_proxy.clone());
    if let Err(e) = cfg.save() {
        return server_error(e);
    }
    Json(json!({"ok": true})).into_response()
}

/// GET /api/workspaces — 已登记的工作区列表与当前激活项。
pub(crate) async fn list_workspaces(State(state): State<SharedState>) -> Response {
    let cfg = state.config.read().await;
    Json(json!({
        "workspaces": cfg.workspaces,
        "current": cfg.workspace,
    }))
    .into_response()
}

/// POST /api/workspaces/add — 登记一个新工作区目录。
///
/// 目录必须真实存在：登记一个不存在的目录会让之后的每次读写都失败，
/// 而失败点在工具层，报错离「你刚才选错了目录」很远。
pub(crate) async fn add_workspace(State(state): State<SharedState>, Json(v): Json<Value>) -> Response {
    let path = v.get("path").and_then(|p| p.as_str()).unwrap_or("").trim().to_string();
    if path.is_empty() {
        return bad_request("path is required");
    }
    if !std::path::PathBuf::from(&path).is_dir() {
        return bad_request(&format!("not a directory: {path}"));
    }
    let mut cfg = state.config.write().await;
    cfg.refresh_from_disk();
    let key = crate::config::workspace_key(&path);
    if !cfg
        .workspaces
        .iter()
        .any(|w| crate::config::workspace_key(w) == key)
    {
        cfg.workspaces.push(path.clone());
    }
    cfg.workspace = path.clone();
    cfg.normalize();
    if let Err(e) = cfg.save() {
        return server_error(e);
    }
    Json(json!({"ok": true, "workspaces": cfg.workspaces, "current": cfg.workspace})).into_response()
}

/// POST /api/workspaces/select — 切换当前工作区。
pub(crate) async fn select_workspace(
    State(state): State<SharedState>,
    Json(v): Json<Value>,
) -> Response {
    let path = v.get("path").and_then(|p| p.as_str()).unwrap_or("").trim().to_string();
    // 空串 = 明确选择「不在项目中」：Agent 回退到进程 cwd。
    if !path.is_empty() && !std::path::PathBuf::from(&path).is_dir() {
        return bad_request(&format!("not a directory: {path}"));
    }
    let mut cfg = state.config.write().await;
    cfg.refresh_from_disk();
    if !path.is_empty() {
        let key = crate::config::workspace_key(&path);
        if !cfg
            .workspaces
            .iter()
            .any(|w| crate::config::workspace_key(w) == key)
        {
            cfg.workspaces.push(path.clone());
        }
    }
    cfg.workspace = path.clone();
    cfg.normalize();
    if let Err(e) = cfg.save() {
        return server_error(e);
    }
    Json(json!({"ok": true, "workspaces": cfg.workspaces, "current": cfg.workspace})).into_response()
}

/// POST /api/workspaces/remove — 从列表里移除一个工作区。
///
/// 移除当前激活项时把激活项置空（回到「不在项目中」），不能留一个指向
/// 已删除目录的激活项——那会让 Agent 的每一次工具调用都失败。
pub(crate) async fn remove_workspace(
    State(state): State<SharedState>,
    Json(v): Json<Value>,
) -> Response {
    let path = v.get("path").and_then(|p| p.as_str()).unwrap_or("").trim().to_string();
    if path.is_empty() {
        return bad_request("path is required");
    }
    let mut cfg = state.config.write().await;
    cfg.refresh_from_disk();
    let key = crate::config::workspace_key(&path);
    cfg.workspaces.retain(|w| crate::config::workspace_key(w) != key);
    if crate::config::workspace_key(&cfg.workspace) == key {
        cfg.workspace = String::new();
    }
    cfg.normalize();
    if let Err(e) = cfg.save() {
        return server_error(e);
    }
    Json(json!({"ok": true, "workspaces": cfg.workspaces, "current": cfg.workspace})).into_response()
}
/// Merge a partial config update. `key` is only replaced when it is non-empty,
/// so the masked echo coming back from the UI never clobbers the real secret.
pub(crate) fn merge_config(cfg: &mut Config, v: &Value) {
    if let Some(o) = v.as_object() {
        for (k, val) in o {
            match k.as_str() {
                "name" => cfg.name = val.as_str().unwrap_or("").to_string(),
                "lang" => cfg.lang = val.as_str().unwrap_or("zh").to_string(),
                "theme" => cfg.theme = val.as_str().unwrap_or("auto").to_string(),
                "font" => cfg.font = val.as_str().unwrap_or("serif").to_string(),
                "size" => cfg.size = val.as_u64().unwrap_or(16) as u32,
                // 排版个性化：字号 / 行距 / 代码字号 / 密度。范围在此收口，
                // 前端滑块再离谱也写不进一份没法看的配置。
                "ui_size" | "uiSize" => {
                    cfg.ui_size = val.as_u64().unwrap_or(13).clamp(11, 18) as u32
                }
                "line_height" | "lineHeight" => {
                    cfg.line_height = (val.as_f64().unwrap_or(1.5) as f32).clamp(1.2, 2.4)
                }
                "code_size" | "codeSize" => {
                    cfg.code_size = val.as_u64().unwrap_or(13).clamp(10, 20) as u32
                }
                "density" => {
                    let s = val.as_str().unwrap_or("cozy").to_string();
                    if ["airy", "cozy", "compact"].contains(&s.as_str()) {
                        cfg.density = s;
                    }
                }
                "width" => cfg.width = val.as_u64().unwrap_or(760) as u32,
                "accent" => cfg.accent = val.as_str().unwrap_or("#d97757").to_string(),
                "speed" => cfg.speed = val.as_u64().unwrap_or(22) as u32,
                "cd" => cfg.cd = val.as_u64().unwrap_or(650) as u32,
                "blur" => cfg.blur = val.as_u64().unwrap_or(8) as u32,
                "sf" => cfg.sf = val.as_f64().unwrap_or(1.5) as f32,
                "trStagger" | "tr_stagger" => {
                    cfg.tr_stagger = val.as_u64().unwrap_or(45).min(140) as u32
                }
                "trDur" | "tr_dur" => {
                    cfg.tr_dur = val.as_u64().unwrap_or(880).clamp(300, 1600) as u32
                }
                "trDist" | "tr_dist" => {
                    cfg.tr_dist = val.as_u64().unwrap_or(26).clamp(8, 64) as u32
                }
                "charAnim" | "char_anim" => {
                    if let Some(s) = val.as_str() {
                        if s == "rise" || s == "blur" {
                            cfg.char_anim = s.to_string();
                        }
                    }
                }
                "anim" => cfg.anim = val.as_f64().unwrap_or(1.0) as f32,
                "stream" => cfg.stream = val.as_bool().unwrap_or(true),
                "think" => cfg.think = val.as_bool().unwrap_or(true),
                "side" => cfg.side = val.as_bool().unwrap_or(true),
                "prefs" => cfg.prefs = val.as_str().unwrap_or("").to_string(),
                "model" => cfg.model = val.as_str().unwrap_or("").to_string(),
                "permissionMode" | "permission_mode" => {
                    let s = val.as_str().unwrap_or("ask").to_string();
                    if crate::config::PERMISSION_MODES.contains(&s.as_str()) {
                        cfg.permission_mode = s;
                    }
                }
                // 0-3 直传:0=显式关闭,不回退默认值
                "thinkingLevel" | "thinking_level" => {
                    cfg.thinking_level = val.as_u64().unwrap_or(2).min(3) as u32
                }
                "workspace" => cfg.workspace = val.as_str().unwrap_or("").to_string(),
                // 整个工作区列表一次性替换（设置页的增删改用专用端点，
                // 这里让 PATCH 也能整体写入，方便手工/脚本配置）。
                "workspaces" => {
                    if let Some(arr) = val.as_array() {
                        cfg.workspaces = arr
                            .iter()
                            .filter_map(|v| v.as_str())
                            .map(|s| s.trim().to_string())
                            .filter(|s| !s.is_empty())
                            .collect();
                    }
                }
                // Same masking rule as provider keys: an echo containing the
                // mask marker never overwrites the stored secret.
                "searchKey" | "search_key" => {
                    let s = val.as_str().unwrap_or("").to_string();
                    if !s.contains('…') && !s.contains('•') {
                        cfg.search_key = s;
                    }
                }
                "anysearchKey" | "anysearch_key" => {
                    let s = val.as_str().unwrap_or("").to_string();
                    if !s.contains('…') && !s.contains('•') {
                        cfg.anysearch_key = s;
                    }
                }
                "searchPref" | "search_pref" => {
                    let s = val.as_str().unwrap_or("auto");
                    if matches!(s, "auto" | "deepseek" | "anysearch" | "multi") {
                        cfg.search_pref = s.to_string();
                    }
                }
                // 搜索供应商管理页：整表替换（顺序即优先级）。kind 只认三家；
                // 至少保留一个启用的供应商，否则忽略本次写入。
                "searchProviders" | "search_providers" => {
                    if let Some(arr) = val.as_array() {
                        let mut out: Vec<crate::config::SearchProviderCfg> = Vec::new();
                        for it in arr {
                            let kind = it.get("kind").and_then(|x| x.as_str()).unwrap_or("").trim().to_lowercase();
                            let kind = match kind.as_str() {
                                "anysearch" => "anysearch",
                                "deepseek" => "deepseek",
                                "engines" | "multi" => "engines",
                                _ => continue,
                            };
                            if out.iter().any(|p| p.kind == kind) {
                                continue;
                            }
                            let name = it.get("name").and_then(|x| x.as_str()).unwrap_or("").trim().to_string();
                            let name = if name.is_empty() {
                                match kind {
                                    "anysearch" => "AnySearch".to_string(),
                                    "deepseek" => "DeepSeek".to_string(),
                                    _ => "多引擎抓取".to_string(),
                                }
                            } else {
                                name
                            };
                            let enabled = it.get("enabled").and_then(|x| x.as_bool()).unwrap_or(true);
                            out.push(crate::config::SearchProviderCfg { kind: kind.to_string(), name, enabled });
                        }
                        if !out.is_empty() && out.iter().any(|p| p.enabled) {
                            cfg.search_providers = out;
                        }
                    }
                }
                // ---- 语音输入（设置 → 语音输入）----
                // 逐字段合并（前端可能只发改动的字段，也可能整块回写）。
                // key 遵循 provider 同款掩码规则：带 `…`/`•` 的回显值不覆盖真值。
                "voice" => {
                    if let Some(vo) = val.as_object() {
                        let gs = |keys: &[&str]| -> Option<String> {
                            keys.iter().find_map(|k| {
                                vo.get(*k).and_then(|x| x.as_str()).map(|s| s.to_string())
                            })
                        };
                        let gb = |keys: &[&str]| -> Option<bool> {
                            keys.iter().find_map(|k| vo.get(*k).and_then(|x| x.as_bool()))
                        };
                        let vc = &mut cfg.voice;
                        if let Some(s) = gs(&["engine"]) {
                            if matches!(s.as_str(), "local" | "deepseek" | "cloud") {
                                vc.engine = s;
                            }
                        }
                        if let Some(s) = gs(&["language", "lang"]) {
                            if matches!(s.as_str(), "auto" | "zh" | "en" | "yue" | "ja" | "ko") {
                                vc.language = s;
                            }
                        }
                        if let Some(s) = gs(&["preset"]) {
                            if crate::voice::find_preset(&s).is_some() {
                                vc.preset = s;
                            }
                        }
                        if let Some(s) = gs(&["base_url", "baseUrl"]) {
                            vc.base_url = s.trim().to_string();
                        }
                        if let Some(s) = gs(&["model"]) {
                            vc.model = s.trim().to_string();
                        }
                        if let Some(s) = gs(&["key"]) {
                            if !s.contains('…') && !s.contains('•') {
                                vc.key = s.trim().to_string();
                            }
                        }
                        if let Some(s) = gs(&["local_model", "localModel"]) {
                            if s == crate::voice::LOCAL_MODEL_ID {
                                vc.local_model = s;
                            }
                        }
                        if let Some(b) = gb(&["auto_send", "autoSend"]) {
                            vc.auto_send = b;
                        }
                    }
                }
                "followupMode" | "followup_mode" => {
                    let s = val.as_str().unwrap_or("queue");
                    if matches!(s, "queue" | "steer") {
                        cfg.followup_mode = s.to_string();
                    }
                }
                // ---- Agent 行为 ----
                "compactionEnabled" | "compaction_enabled" => {
                    cfg.compaction_enabled = val.as_bool().unwrap_or(true);
                }
                "compactionPct" | "compaction_pct" => {
                    cfg.compaction_pct = val.as_u64().unwrap_or(85).clamp(50, 95) as u32;
                }
                "askAutoResolve" | "ask_auto_resolve" => {
                    cfg.ask_auto_resolve = val.as_bool().unwrap_or(false);
                }
                "keepAwake" | "keep_awake" => {
                    cfg.keep_awake = val.as_bool().unwrap_or(false);
                }
                "ctxWarnPct" | "ctx_warn_pct" => {
                    cfg.ctx_warn_pct = val.as_u64().unwrap_or(80).clamp(50, 95) as u32;
                }
                "browserHeadless" | "browser_headless" => {
                    cfg.browser_headless = val.as_bool().unwrap_or(true);
                }
                "linkTarget" | "link_target" => {
                    // 只接受已知值：未知值原样落盘会让前端路由到不存在的分支。
                    // "window"（独立浏览器窗口）已删除，旧配置回落 "side"。
                    let s = val.as_str().unwrap_or("side");
                    cfg.link_target = if matches!(s, "side" | "system") {
                        s.to_string()
                    } else {
                        "side".to_string()
                    };
                }
                // ---- 通知 ----
                "notify" => cfg.notify = val.as_bool().unwrap_or(true),
                "notifySound" | "notify_sound" => {
                    cfg.notify_sound = val.as_bool().unwrap_or(false);
                }
                // ---- 会话管理 ----
                "autoArchiveDays" | "auto_archive_days" => {
                    cfg.auto_archive_days = val.as_u64().unwrap_or(0).clamp(0, 365) as u32;
                }
                // ---- 代码块 ----
                "codeLineNumbers" | "code_line_numbers" => {
                    cfg.code_line_numbers = val.as_bool().unwrap_or(true);
                }
                "codeWrap" | "code_wrap" => {
                    cfg.code_wrap = val.as_bool().unwrap_or(false);
                }
                // ---- 网络与隐私 ----
                "httpProxy" | "http_proxy" => {
                    cfg.http_proxy = val.as_str().unwrap_or("").trim().to_string();
                }
                "httpNoProxy" | "http_no_proxy" => {
                    cfg.http_no_proxy = val.as_str().unwrap_or("").trim().to_string();
                }
                "modelIoLog" | "model_io_log" => {
                    cfg.model_io_log = val.as_bool().unwrap_or(false);
                }
                // ---- 输入行为 ----
                "enterMode" | "enter_mode" => {
                    let s = val.as_str().unwrap_or("enter");
                    if matches!(s, "enter" | "ctrl") {
                        cfg.enter_mode = s.to_string();
                    }
                }
                // ---- 数据治理 ----
                "sessionRetentionDays" | "session_retention_days" => {
                    cfg.session_retention_days =
                        val.as_u64().unwrap_or(0).clamp(0, 3650) as u32;
                }
                // ---- hooks ----
                "hooks" => {
                    if let Ok(hs) = serde_json::from_value(val.clone()) {
                        cfg.hooks = hs;
                    }
                }
                // ---- MCP ----
                "mcpServers" | "mcp_servers" => {
                    if let Ok(ms) = serde_json::from_value(val.clone()) {
                        cfg.mcp_servers = ms;
                    }
                }
                // ---- 模型路由 ----
                //  │「自动选模型」已整体移除：autoModel 键按未知键忽略，
                //  fallbackChain 的失败降级仍可配置。
                "fallbackChain" | "fallback_chain" => {
                    let chain: Vec<String> = val
                        .as_array()
                        .map(|a| {
                            a.iter()
                                .filter_map(|x| x.as_str().map(|s| s.to_string()))
                                .collect()
                        })
                        .unwrap_or_default();
                    cfg.fallback_chain = chain;
                    // 去重 + 截断到 5 条在 normalize 里收口。
                    cfg.normalize();
                }
                // ---- profiles ----
                "profiles" => {
                    if let Ok(ps) = serde_json::from_value(val.clone()) {
                        cfg.profiles = ps;
                    }
                }
                "activeProfile" | "active_profile" => {
                    cfg.active_profile = val.as_str().unwrap_or("").to_string();
                }
                "systemPrompt" | "system_prompt" => {
                    cfg.system_prompt = val.as_str().unwrap_or("").to_string()
                }
                "systemPromptRaw" | "system_prompt_raw" => {
                    cfg.system_prompt_raw = val.as_str().unwrap_or("").to_string()
                }
                // 整表替换（同 profiles/hooks 的语义）：前端每次提交都是完整
                // 数组，部分合并反而会让「删了一条」变成删不掉。
                "injections" => {
                    if let Ok(list) = serde_json::from_value::<Vec<crate::config::InjectionConfig>>(
                        val.clone(),
                    ) {
                        cfg.injections = list;
                    }
                }
                "builtinTemplate" | "builtin_template" => {
                    cfg.builtin_template = val.as_str().unwrap_or("").to_string()
                }
                "userNickname" | "user_nickname" => {
                    cfg.user_nickname = val.as_str().unwrap_or("").to_string()
                }
                "assistantName" | "assistant_name" => {
                    cfg.assistant_name = val.as_str().unwrap_or("").to_string()
                }
                "locale" => cfg.locale = val.as_str().unwrap_or("").to_string(),
                // 一键关闭全部动画。放在后端而不是只存 localStorage：
                // 两个窗口（主界面 + 独立浏览器）各有自己的 localStorage，
                // 走配置才能保持一致。
                "animOff" | "anim_off" => cfg.anim_off = val.as_bool().unwrap_or(false),
                // 一键关闭所有模糊效果（逐字/弹层/数字翻转/毛玻璃/底图）。
                "blurOff" | "blur_off" => cfg.blur_off = val.as_bool().unwrap_or(false),
                // OS 级桌面接管预允许（takeover.rs）：确认框勾「记住」与
                // 设置开关写同一个字段，false 即恢复每轮询问。
                "desktopAllow" | "desktop_takeover_allowed" => {
                    cfg.desktop_takeover_allowed = val.as_bool().unwrap_or(false);
                }
                "providers" => {
                    if let Some(arr) = val.as_array() {
                        for p in arr {
                            merge_provider(cfg, p);
                        }
                    }
                }
                _ => {}
            }
        }
    }
}

pub(crate) fn merge_provider(cfg: &mut Config, v: &Value) {
    let Some(id) = v.get("id").and_then(|x| x.as_str()) else {
        return;
    };
    if let Some(p) = cfg.providers.iter_mut().find(|p| p.id == id) {
        if let Some(name) = v.get("name").and_then(|x| x.as_str()) {
            if !name.is_empty() {
                p.name = name.to_string();
            }
        }
        if let Some(c) = v.get("color").and_then(|x| x.as_str()) {
            p.color = c.to_string();
        }
        if let Some(i) = v.get("icon").and_then(|x| x.as_str()) {
            p.icon = i.to_string();
        }
        if let Some(b) = v.get("enabled").and_then(|x| x.as_bool()) {
            p.enabled = b;
        }
        if let Some(u) = v.get("baseUrl").and_then(|x| x.as_str()).or_else(|| v.get("base_url").and_then(|x| x.as_str())) {
            if !u.is_empty() {
                p.base_url = u.to_string();
            }
        }
        if let Some(a) = v.get("api").and_then(|x| x.as_str()) {
            if !a.is_empty() {
                p.api = a.to_string();
            }
        }
        if let Some(k) = v.get("key").and_then(|x| x.as_str()) {
            // A masked key (contains …) must not overwrite the stored one.
            if !k.is_empty() && !k.contains('…') && !k.contains('•') {
                p.key = k.to_string();
            }
        }
        if let Some(models) = v.get("models").and_then(|x| x.as_array()) {
            for m in models {
                let Some(mid) = m.get("id").and_then(|x| x.as_str()) else {
                    continue;
                };
                // 删除标记已经由 apply_patch_deletions 处理过了：这里必须跳过，
                // 否则被删掉的模型会以一份默认字段重新追加回来——表现就是
                // 「删了 / 改完之后又冒出一个同名条目」。
                if m.get("deleted").and_then(|x| x.as_bool()) == Some(true) {
                    continue;
                }
                // 改名：编辑器会把旧 id 放在 oldId 里。先把旧条目摘掉，再按新 id 落库，
                // 否则 upsert 只认 id，旧的那条会原样留着，看起来像「没生效 + 复制了一份」。
                if let Some(old) = m.get("oldId").and_then(|x| x.as_str()) {
                    if !old.is_empty() && old != mid {
                        p.models.retain(|x| x.id != old);
                    }
                }
                if let Some(mc) = p.models.iter_mut().find(|x| x.id == mid) {
                    if let Some(n) = m.get("name").and_then(|x| x.as_str()) {
                        mc.name = n.to_string();
                    }
                    if let Some(c) = m.get("context").and_then(|x| x.as_u64()) {
                        mc.context = c;
                    }
                    if let Some(c) = m.get("max_output").and_then(|x| x.as_u64()) {
                        mc.max_output = c;
                    }
                    if let Some(t) = m.get("vision").and_then(|x| x.as_bool()) {
                        mc.vision = t;
                    }
                    if let Some(t) = m.get("tools").and_then(|x| x.as_bool()) {
                        mc.tools = t;
                    }
                    if let Some(t) = m.get("thinking").and_then(|x| x.as_bool()) {
                        mc.thinking = t;
                    }
                    if let Some(t) = m.get("structured").and_then(|x| x.as_bool()) {
                        mc.structured = t;
                    }
                    if let Some(t) = m.get("native_search").and_then(|x| x.as_bool()) {
                        mc.native_search = t;
                    }
                    if let Some(t) = m.get("enabled").and_then(|x| x.as_bool()) {
                        mc.enabled = t;
                    }
                    if let Some(l) = m.get("levels").and_then(|x| x.as_array()) {
                        mc.levels = l
                            .iter()
                            .filter_map(|v| v.as_str().map(String::from))
                            .collect();
                    }
                    if let Some(x) = m.get("mapping").and_then(|x| x.as_str()) {
                        mc.mapping = x.to_string();
                    }
                } else if let Ok(mc) = serde_json::from_value::<crate::config::ModelConfig>(m.clone()) {
                    p.models.push(mc);
                }
            }
            // 同一个 id 只保留最后一条：历史 PATCH 已经可能写进重复项，顺手清掉。
            let mut seen = std::collections::HashSet::new();
            let mut kept: Vec<crate::config::ModelConfig> = Vec::new();
            for mc in p.models.drain(..).rev() {
                if seen.insert(mc.id.clone()) {
                    kept.push(mc);
                }
            }
            kept.reverse();
            p.models = kept;
        }
    } else if let Ok(p) = serde_json::from_value::<ProviderConfig>(v.clone()) {
        cfg.providers.push(p);
    }
}

pub(crate) async fn get_providers(State(state): State<SharedState>) -> Response {
    let cfg = state.config.read().await;
    let list: Vec<Value> = cfg
        .providers
        .iter()
        .map(|p| {
            let mut v = serde_json::to_value(p.masked()).unwrap_or_default();
            // 免费通道不需要 key（匿名），hasKey=true 以免 UI 把它标成缺配置。
            v["hasKey"] = json!(!p.key.is_empty() || p.api == "opencode-free");
            v
        })
        .collect();
    Json(json!({"providers": list})).into_response()
}

#[derive(Debug, Deserialize)]
pub(crate) struct TestReq {
    provider_id: String,
    /// Test this specific model instead of the provider's first enabled one.
    #[serde(default)]
    model: String,
}

/// GET /api/providers/{id}/models —— 从上游拉取该供应商的模型目录。
pub(crate) async fn list_provider_models(
    State(state): State<SharedState>,
    Path(id): Path<String>,
) -> Response {
    let cfg = state.config.read().await;
    let Some(p) = cfg.providers.iter().find(|p| p.id == id) else {
        return bad_request("unknown provider");
    };
    // 用未打码的 key 去问上游（上游要的就是真 key）。
    match crate::models::list_upstream(p).await {
        Ok(models) => Json(json!({ "models": models })).into_response(),
        Err(e) => bad_request(&e.to_string()),
    }
}

pub(crate) async fn test_provider(
    State(state): State<SharedState>,
    Json(r): Json<TestReq>,
) -> Response {
    let (p, chosen) = {
        let cfg = state.config.read().await;
        let Some(p) = cfg.providers.iter().find(|p| p.id == r.provider_id) else {
            return bad_request("unknown provider");
        };
        // 指定模型就测它，否则测第一个启用的模型。
        let chosen = if !r.model.is_empty() {
            p.models.iter().find(|m| m.id == r.model)
        } else {
            p.models.iter().find(|m| m.enabled)
        }
        .cloned();
        (p.clone(), chosen)
    };
    let model_id = chosen.as_ref().map(|m| m.id.clone()).unwrap_or_default();
    let thinking = chosen.as_ref().map(|m| m.thinking).unwrap_or(false);
    let levels = chosen
        .as_ref()
        .map(|m| crate::config::model_levels(&p, m))
        .unwrap_or_default();
    let mapping = chosen.as_ref().map(|m| m.mapping.clone()).unwrap_or_default();
    let deepseek = crate::config::provider_is_deepseek(&p)
        || model_id.to_ascii_lowercase().contains("deepseek");
    let bound: Box<dyn crate::provider::Provider> = match p.api.as_str() {
        "anthropic" => Box::new(
            crate::provider::anthropic::AnthropicProvider::new(&p)
                .with_model(&model_id, thinking),
        ),
        "openai" => Box::new(
            crate::provider::openai::chat(&p)
                .with_model(&model_id)
                .with_reasoning(levels, &mapping, deepseek),
        ),
        "opencode-free" => Box::new(
            crate::provider::opencode_free::OpenCodeFree::new(&p).with_model(&model_id),
        ),
        _ => Box::new(
            crate::provider::openai::responses(&p)
                .with_model(&model_id)
                .with_reasoning(levels, &mapping, deepseek),
        ),
    };
    match bound.test().await {
        Ok(report) => Json(json!(report)).into_response(),
        Err(e) => server_error(e),
    }
}

pub(crate) async fn get_models(State(state): State<SharedState>) -> Response {
    let cfg = state.config.read().await;
    let mut out = Vec::new();
    for p in cfg.providers.iter().filter(|p| p.enabled) {
        for m in p.models.iter().filter(|m| m.enabled) {
            out.push(json!({
                "value": format!("{}/{}", p.id, m.id),
                "label": m.name,
                "provider": p.name,
                "context": m.context,
                "vision": m.vision,
                "thinking": m.thinking,
                "levels": crate::config::model_levels(p, m),
            }));
        }
    }
    Json(json!({"models": out, "current": cfg.model})).into_response()
}

#[derive(Debug, Deserialize)]
pub(crate) struct ApplyProfileReq {
    id: String,
}

/// POST /api/profiles/apply — 把命名 Profile 的 model/permission/thinking
/// 套到当前配置并激活（前端模型菜单/设置页一键切换）。
pub(crate) async fn apply_profile(
    State(state): State<SharedState>,
    Json(r): Json<ApplyProfileReq>,
) -> Response {
    let mut cfg = state.config.write().await;
    cfg.refresh_from_disk();
    let Some(p) = cfg.profiles.iter().find(|p| p.id == r.id).cloned() else {
        return bad_request("profile 不存在");
    };
    cfg.model = p.model.clone();
    cfg.permission_mode = p.permission_mode.clone();
    cfg.thinking_level = p.thinking_level;
    cfg.active_profile = p.id.clone();
    crate::config::set_proxy(cfg.http_proxy.clone(), cfg.http_no_proxy.clone());
    if let Err(e) = cfg.save() {
        return server_error(e);
    }
    Json(json!({
        "ok": true,
        "model": cfg.model,
        "permission_mode": cfg.permission_mode,
        "thinking_level": cfg.thinking_level,
    }))
    .into_response()
}

/// GET /api/permissions —— 读出权限规则（permissions.toml）。
/// POST /api/permissions —— 覆盖写入规则。
///
/// 规则模型：{tool, path, action: allow|deny, exact}。
/// `exact: true` 表示 path 存的是字面量（shell 存命令原文），匹配按等值比较；
/// 否则按 glob 语义。
pub(crate) async fn get_permissions(
) -> Response {
    let rs = crate::permission::RuleSet::load();
    Json(json!({ "allow": rs.allow, "deny": rs.deny, "ask": rs.ask })).into_response()
}

pub(crate) async fn put_permissions(
    body: axum::body::Bytes,
) -> Response {
    // 整体反序列化：allow / deny / ask 三张表 + 每条规则的 cmd 命令模式
    let rs: crate::permission::RuleSet = match serde_json::from_slice(&body) {
        Ok(v) => v,
        Err(e) => return bad_request(&format!("invalid JSON: {e}")),
    };
    if let Err(e) = rs.save() {
        return server_error(e);
    }
    Json(json!({"ok": true})).into_response()
}



// ===== ported from main (restored during 2026-12-05 merge repair) =====

/// GET /api/config/builtin-prompt —— 内置提示词的**默认模板**。
///
/// 返回的是编译期常量（含 `{{变量}}` 占位符），不是渲染后的结果：设置页的
/// 编辑器要显示「可编辑的模板」而不是一次快照。前端「恢复默认」也用它。
pub(crate) async fn get_builtin_prompt(headers: HeaderMap, State(state): State<SharedState>) -> Response {
    if !check_auth(&headers, None, &state) {
        return unauthorized();
    }
    Json(json!({
        "template": crate::agent::BUILTIN_PROMPT_TEMPLATE,
        "customized": !state.config.read().await.builtin_template.trim().is_empty(),
    }))
    .into_response()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::Config;
    use crate::voice::{find_preset, LOCAL_MODEL_ID};
    use serde_json::json;

    #[test]
    fn merge_voice_engine_whitelist() {
        let mut c = Config::default();
        merge_config(&mut c, &json!({"voice": {"engine": "cloud"}}));
        assert_eq!(c.voice.engine, "cloud");
        merge_config(&mut c, &json!({"voice": {"engine": "deepseek"}}));
        assert_eq!(c.voice.engine, "deepseek");
        merge_config(&mut c, &json!({"voice": {"engine": "local"}}));
        assert_eq!(c.voice.engine, "local");
        // 非法值被忽略，保留上一个合法值。
        merge_config(&mut c, &json!({"voice": {"engine": "whisper.cpp"}}));
        assert_eq!(c.voice.engine, "local");
    }

    #[test]
    fn merge_voice_language_whitelist() {
        let mut c = Config::default();
        for ok in ["auto", "zh", "en", "yue", "ja", "ko"] {
            merge_config(&mut c, &json!({"voice": {"language": ok}}));
            assert_eq!(c.voice.language, ok);
        }
        merge_config(&mut c, &json!({"voice": {"language": "fr"}}));
        assert_eq!(c.voice.language, "ko");
    }

    #[test]
    fn merge_voice_preset_whitelist() {
        let mut c = Config::default();
        merge_config(&mut c, &json!({"voice": {"preset": "groq"}}));
        assert_eq!(c.voice.preset, "groq");
        assert!(find_preset("groq").is_some());
        merge_config(&mut c, &json!({"voice": {"preset": "nope"}}));
        assert_eq!(c.voice.preset, "groq");
    }

    #[test]
    fn merge_voice_base_url_and_model_trim() {
        let mut c = Config::default();
        merge_config(
            &mut c,
            &json!({"voice": {"base_url": "  https://x.example/v1/  ", "model": "  my-model  "}}),
        );
        // 只 trim 两端空白；末尾斜杠不在 merge 层规范化（cloud_base_url 里去尾斜杠）。
        assert_eq!(c.voice.base_url, "https://x.example/v1/");
        assert_eq!(c.voice.model, "my-model");
    }

    #[test]
    fn merge_voice_masked_key_does_not_overwrite_but_plain_key_does() {
        let mut c = Config::default();
        c.voice.key = "real-secret-key".into();
        // 含 … 的掩码回显不覆盖真值。
        merge_config(&mut c, &json!({"voice": {"key": "real…key"}}));
        assert_eq!(c.voice.key, "real-secret-key");
        // 含 • 的掩码回显同样不覆盖。
        merge_config(&mut c, &json!({"voice": {"key": "••••"}}));
        assert_eq!(c.voice.key, "real-secret-key");
        // 明文 key 覆盖。
        merge_config(&mut c, &json!({"voice": {"key": "brand-new-key"}}));
        assert_eq!(c.voice.key, "brand-new-key");
    }

    #[test]
    fn merge_voice_camel_and_snake_case_fields() {
        let mut c = Config::default();
        merge_config(
            &mut c,
            &json!({"voice": {"baseUrl": "https://camel.example/v1", "autoSend": true, "localModel": LOCAL_MODEL_ID}}),
        );
        assert_eq!(c.voice.base_url, "https://camel.example/v1");
        assert!(c.voice.auto_send);
        assert_eq!(c.voice.local_model, LOCAL_MODEL_ID);
        // snake_case 同样生效。
        merge_config(
            &mut c,
            &json!({"voice": {"base_url": "https://snake.example/v1", "auto_send": false}}),
        );
        assert_eq!(c.voice.base_url, "https://snake.example/v1");
        assert!(!c.voice.auto_send);
    }

    #[test]
    fn merge_voice_local_model_only_accepts_known_id() {
        let mut c = Config::default();
        merge_config(&mut c, &json!({"voice": {"localModel": "other-model"}}));
        assert_eq!(c.voice.local_model, LOCAL_MODEL_ID);
        merge_config(&mut c, &json!({"voice": {"localModel": LOCAL_MODEL_ID}}));
        assert_eq!(c.voice.local_model, LOCAL_MODEL_ID);
    }

    #[test]
    fn mask_voice_entry_masks_nonempty_key_and_flags_has_key() {
        let mut vc = json!({"key": "sk-abcdefghijklmnop", "engine": "cloud"});
        mask_voice_entry(&mut vc);
        let key = vc["key"].as_str().unwrap();
        assert!(key.contains('…'), "long key must be masked with …: {key}");
        assert_eq!(vc["hasKey"], json!(true));

        let mut short = json!({"key": "abc"});
        mask_voice_entry(&mut short);
        assert_eq!(short["key"], "•••");
        assert_eq!(short["hasKey"], json!(true));

        let mut empty = json!({"key": ""});
        mask_voice_entry(&mut empty);
        assert_eq!(empty["key"], json!(""));
        assert_eq!(empty["hasKey"], json!(false));
    }

    #[test]
    fn merge_text_rise_animation_three_fields_with_clamps() {
        let mut c = Config::default();
        assert_eq!((c.tr_stagger, c.tr_dur, c.tr_dist), (45, 880, 26));
        merge_config(&mut c, &json!({"trStagger": 90, "trDur": 1200, "trDist": 48}));
        assert_eq!((c.tr_stagger, c.tr_dur, c.tr_dist), (90, 1200, 48));
        // snake_case 同样识别，越界值收口到滑块合法区间。
        merge_config(&mut c, &json!({"tr_stagger": 999, "tr_dur": 50, "tr_dist": 999}));
        assert_eq!((c.tr_stagger, c.tr_dur, c.tr_dist), (140, 300, 64));
        merge_config(&mut c, &json!({"trStagger": 0, "trDur": 1600, "trDist": 8}));
        assert_eq!((c.tr_stagger, c.tr_dur, c.tr_dist), (0, 1600, 8));
    }

    #[test]
    fn merge_char_anim_style_whitelist() {
        let mut c = Config::default();
        assert_eq!(c.char_anim, "rise");
        merge_config(&mut c, &json!({"charAnim": "blur"}));
        assert_eq!(c.char_anim, "blur");
        merge_config(&mut c, &json!({"char_anim": "rise"}));
        assert_eq!(c.char_anim, "rise");
        // 非法样式忽略，保留上一个合法值。
        merge_config(&mut c, &json!({"charAnim": "explode"}));
        assert_eq!(c.char_anim, "rise");
    }
}
