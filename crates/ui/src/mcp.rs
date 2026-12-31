//! Port of legacy-js.txt lines 14884–15401: MCP 服务器管理页（`mcp*` / `renderMcpPage`）
//! + 搜索供应商页复用的 `srp*` 辅助函数（`renderSearchPage` 在 pages_misc.rs）。
//!
//! 对应旧函数：mcpPairs / mcpKvText / mcpPrefix / mcpNewEdit / mcpEditFrom /
//! mcpParseArgs / mcpParseKv / mcpEditorHtml / mcpCard / mcpPaintStats / mcpDraw /
//! mcpSchedulePoll / mcpLoad / mcpConnect / mcpToggle / mcpDelete / mcpSave /
//! renderMcpPage / srpName / srpDefaultKind / srpIco。

use crate::api;
use crate::dom;
use crate::dom::El;
use crate::i18n;
use crate::icons;
use crate::settings;
use crate::ui_kit;
use crate::util;
use serde_json::{json, Value};
use std::any::Any;
use std::cell::{Cell, RefCell};
use std::collections::HashSet;
use wasm_bindgen::closure::Closure;
use wasm_bindgen::JsValue;

// ------------------------------------------------------------------ 顶层状态

crate::gcell!(mcp_servers: Vec<Value> = Vec::new());
crate::gcell!(mcp_status: Value = json!({}));
crate::gcell!(mcp_edit: Option<McpEdit> = None);
crate::gcell!(mcp_loaded: bool = false);
crate::gcell!(mcp_load_err: String = String::new());
crate::gcell!(mcp_busy: Value = json!({}));
crate::gcell!(mcp_poll: i32 = 0);

// 旧 host.onclick / oninput / onkeydown 为属性赋值；闭包留存于本模块，重复进入不叠加。
thread_local! {
    static HOST_CBS: RefCell<Vec<Box<dyn Any>>> = RefCell::new(Vec::new());
    static KEY_CBS: RefCell<Vec<Box<dyn Any>>> = RefCell::new(Vec::new());
}

thread_local! {
    // 旧 MCP_LOAD_SEQ：防止过期的拉取结果覆盖新状态。
    static MCP_LOAD_SEQ: Cell<u32> = Cell::new(0);
}

// 旧 SRP_KINDS / SRP_PICK（renderSearchPage 复用，见 pages_misc.rs）。
pub const SRP_KINDS: [&str; 3] = ["anysearch", "deepseek", "engines"];
crate::gcell!(pub srp_pick: bool = false);

/// 旧 MCP_EDIT：编辑器表单快照（new / edit）。
#[derive(Clone, Default)]
pub struct McpEdit {
    pub mode: String,
    pub id: String,
    pub name: String,
    pub type_: String,
    pub command: String,
    pub args_text: String,
    pub env_text: String,
    pub url: String,
    pub headers_text: String,
    pub timeout_sec: String,
    pub enabled: bool,
}

// ------------------------------------------------------------------ 小工具

/// JS `String(x)`：字符串原样输出，null → 空串，其余按 JSON 标量显示。
fn js_str(x: &Value) -> String {
    match x {
        Value::String(s) => s.clone(),
        Value::Null => String::new(),
        Value::Bool(b) => b.to_string(),
        Value::Number(n) => n.to_string(),
        other => other.to_string(),
    }
}

fn is_http(ty: &str) -> bool {
    ty == "http" || ty == "streamable-http" || ty == "streamable_http"
}

fn id_valid(id: &str) -> bool {
    !id.is_empty() && id.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-' || c == '_')
}

fn url_is_http(u: &str) -> bool {
    let l = u.to_lowercase();
    l.starts_with("http://") || l.starts_with("https://")
}

/// 旧 spHead(title, desc, extra) —— 页头（标题 + 描述 + 右侧按钮槽）。
fn sp_head(title: &str, desc: &str, extra: &str) -> String {
    let desc_html = if desc.is_empty() {
        String::new()
    } else {
        format!("<p>{}</p>", util::esc(desc))
    };
    format!(
        "<div class=\"hd\"><div><h2>{}</h2>{desc_html}</div>{extra}</div>",
        util::esc(title)
    )
}

// ------------------------------------------------------------------ 解析 / 映射

/// `mcpPairs(v)` — 环境变量 / 请求头解析成 [k, v] 数组，过滤空键。
pub fn mcp_pairs(v: &Value) -> Vec<(String, String)> {
    if let Some(arr) = v.as_array() {
        return arr
            .iter()
            .filter_map(|p| {
                let pair = if let Some(pa) = p.as_array() {
                    let k = pa.get(0).map(js_str).unwrap_or_default();
                    let val = pa.get(1).map(js_str).unwrap_or_default();
                    (k, val)
                } else {
                    let k = p
                        .get("key")
                        .map(js_str)
                        .or_else(|| p.get("name").map(js_str))
                        .unwrap_or_default();
                    let val = p.get("value").map(js_str).unwrap_or_default();
                    (k, val)
                };
                if pair.0.is_empty() {
                    None
                } else {
                    Some(pair)
                }
            })
            .collect();
    }
    if v.is_object() {
        return v
            .as_object()
            .unwrap()
            .iter()
            .map(|(k, x)| (k.clone(), js_str(x)))
            .filter(|(k, _)| !k.is_empty())
            .collect();
    }
    vec![]
}

/// `mcpKvText(v)` — 键值对转 `k=v` 多行文本。
pub fn mcp_kv_text(v: &Value) -> String {
    mcp_pairs(v)
        .iter()
        .map(|(k, x)| format!("{k}={x}"))
        .collect::<Vec<_>>()
        .join("\n")
}

/// `mcpPrefix(sv)` — 工具名前缀（避免不同服务器工具重名）。
pub fn mcp_prefix(sv: &Value) -> String {
    let nm = {
        let n = js_str(&util::vget(sv, "name"));
        if n.is_empty() { js_str(&util::vget(sv, "id")) } else { n }
    };
    let nm: String = nm
        .to_lowercase()
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() || c == '_' { c } else { '_' })
        .collect();
    format!("mcp_{}_", if nm.is_empty() { "server" } else { &nm })
}

/// `mcpNewEdit()` — 新建服务器的表单初始值。
pub fn mcp_new_edit() -> McpEdit {
    McpEdit {
        mode: "new".into(),
        id: String::new(),
        name: String::new(),
        type_: "stdio".into(),
        command: String::new(),
        args_text: String::new(),
        env_text: String::new(),
        url: String::new(),
        headers_text: String::new(),
        timeout_sec: "60".into(),
        enabled: true,
    }
}

/// `mcpEditFrom(sv)` — 从已有服务器配置回填表单。
pub fn mcp_edit_from(sv: &Value) -> McpEdit {
    let raw_ty = if !util::vstr(sv, "type").is_empty() {
        util::vstr(sv, "type")
    } else {
        util::vstr(sv, "transport")
    };
    let ty = raw_ty.to_lowercase();
    let type_ = if is_http(&ty) { "http" } else { "stdio" };
    let timeout_ms = util::vnum(sv, "timeout_ms", 60000.0);
    let timeout_sec = format!("{}", 1.max((timeout_ms / 1000.0).round() as i64));
    McpEdit {
        mode: "edit".into(),
        id: util::vstr(sv, "id"),
        name: util::vstr(sv, "name"),
        type_: type_.into(),
        command: util::vstr(sv, "command"),
        args_text: util::varr(sv, "args")
            .iter()
            .map(js_str)
            .collect::<Vec<_>>()
            .join("\n"),
        env_text: mcp_kv_text(&util::vget(sv, "env")),
        url: util::vstr(sv, "url"),
        headers_text: mcp_kv_text(&util::vget(sv, "headers")),
        timeout_sec,
        enabled: util::vbool(sv, "enabled", true),
    }
}

/// `mcpParseArgs(text)` — 逐行拆分命令参数，去掉成对引号。
pub fn mcp_parse_args(text: &str) -> Vec<String> {
    text.split(|c| c == '\n' || c == '\r')
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .map(|s| {
            let ch0 = s.chars().next();
            let chl = s.chars().last();
            if s.len() >= 2
                && ((ch0 == Some('"') && chl == Some('"')) || (ch0 == Some('\'') && chl == Some('\'')))
            {
                s[1..s.len() - 1].to_string()
            } else {
                s
            }
        })
        .collect()
}

/// `mcpParseKv(text)` — 解析 `k=v` / `k: v` 多行；出错 toast 并返回 None。
pub fn mcp_parse_kv(text: &str) -> Option<Vec<(String, String)>> {
    let mut out = Vec::new();
    for (i, line) in text.split(|c| c == '\n' || c == '\r').enumerate() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let eq = line.find('=');
        let co = line.find(':');
        let idx = match (eq, co) {
            (Some(a), Some(b)) => Some(a.min(b)),
            (Some(a), None) => Some(a),
            (None, Some(b)) => Some(b),
            (None, None) => None,
        };
        let idx = match idx {
            Some(i) => i,
            None => 0,
        };
        if idx <= 0 {
            ui_kit::toast(&i18n::tf("mcp_kv_bad", &[("n", &(i + 1).to_string())]));
            return None;
        }
        let k = line[..idx].trim().to_string();
        let v = line[idx + 1..].trim().to_string();
        if k.is_empty() {
            ui_kit::toast(&i18n::tf("mcp_kv_bad", &[("n", &(i + 1).to_string())]));
            return None;
        }
        out.push((k, v));
    }
    Some(out)
}

// ------------------------------------------------------------------ HTML 片段

/// `mcpEditorHtml()` — 新建 / 编辑服务器表单。
fn mcp_editor_html() -> String {
    let ed = mcp_edit().unwrap_or_default();
    let is_edit = ed.mode == "edit";
    let stdio = ed.type_ != "http";
    let fields = if stdio {
        format!(
            r#"<label class="mcp-f full"><span>{}</span><input data-mf="command" value="{}" placeholder="npx" spellcheck="false" autocomplete="off"></label>
<label class="mcp-f full"><span>{}</span><textarea data-mf="argsText" rows="3" placeholder="-y&#10;@modelcontextprotocol/server-filesystem&#10;." spellcheck="false">{}</textarea><small>{}</small></label>
<label class="mcp-f full"><span>{}</span><textarea data-mf="envText" rows="3" placeholder="API_KEY=..." spellcheck="false">{}</textarea><small>{}</small></label>"#,
            util::esc(&i18n::t("mcp_f_cmd")),
            util::esc(&ed.command),
            util::esc(&i18n::t("mcp_f_args")),
            util::esc(&ed.args_text),
            util::esc(&i18n::t("mcp_f_args_hint")),
            util::esc(&i18n::t("mcp_f_env")),
            util::esc(&ed.env_text),
            util::esc(&i18n::t("mcp_f_kv_hint")),
        )
    } else {
        format!(
            r#"<label class="mcp-f full"><span>{}</span><input data-mf="url" value="{}" placeholder="https://example.com/mcp" spellcheck="false" autocomplete="off"></label>
<label class="mcp-f full"><span>{}</span><textarea data-mf="headersText" rows="3" placeholder="Authorization: Bearer ..." spellcheck="false">{}</textarea><small>{}</small></label>"#,
            util::esc(&i18n::t("mcp_f_url")),
            util::esc(&ed.url),
            util::esc(&i18n::t("mcp_f_headers")),
            util::esc(&ed.headers_text),
            util::esc(&i18n::t("mcp_f_kv_hint")),
        )
    };
    let saving = mcp_busy()
        .get("__save")
        .and_then(|x| x.as_bool())
        .unwrap_or(false);
    let save_disabled = if saving { " disabled" } else { "" };
    let save_label = if saving {
        i18n::t("mcp_saving")
    } else {
        i18n::t("mcp_save_btn")
    };
    let type_stdio_cls = if stdio { "on" } else { "" };
    let type_http_cls = if stdio { "" } else { "on" };
    format!(
        r#"<div class="mcpc ed"><div class="mcp-edhd">{ic_plug}<b>{title}</b><span class="fl"></span>
<button class="btn" data-mcp-cancel="1">{cancel}</button>
<button class="btn pri" data-mcp-save="1"{save_disabled}>{save_label}</button></div>
<div class="mcp-form">
<label class="mcp-f"><span>{name}</span><input data-mf="name" value="{name_v}" placeholder="filesystem" spellcheck="false" autocomplete="off"></label>
<label class="mcp-f"><span>{id}</span><input data-mf="id" value="{id_v}" placeholder="auto" spellcheck="false" autocomplete="off"{id_disabled}></label>
<div class="mcp-f"><span>{type_l}</span><div class="mcp-seg">
<button type="button" data-mcp-type="stdio" class="{type_stdio_cls}">stdio</button>
<button type="button" data-mcp-type="http" class="{type_http_cls}">HTTP</button>
</div></div>
<div class="mcp-f"><span>{timeout}</span><input data-mf="timeoutSec" type="number" min="1" max="300" step="1" value="{timeout_v}"></div>
{fields}
<div class="mcp-f"><span>{enabled}</span><div class="mcp-ftg"><button type="button" class="tg{en_on}" data-mcp-en="1"></button></div></div>
</div></div>"#,
        ic_plug = icons::ic("plug"),
        title = util::esc(&i18n::t(if is_edit { "mcp_edit_title" } else { "mcp_new_title" })),
        cancel = util::esc(&i18n::t("mcp_cancel_btn")),
        save_label = util::esc(&save_label),
        name = util::esc(&i18n::t("mcp_f_name")),
        name_v = util::esc(&ed.name),
        id = util::esc(&i18n::t("mcp_f_id")),
        id_v = util::esc(&ed.id),
        id_disabled = if is_edit { " disabled" } else { "" },
        type_l = util::esc(&i18n::t("mcp_f_type")),
        timeout = util::esc(&i18n::t("mcp_f_timeout")),
        timeout_v = util::esc(&ed.timeout_sec),
        enabled = util::esc(&i18n::t("mcp_f_enabled")),
        en_on = if ed.enabled { " on" } else { "" },
    )
}

/// `mcpCard(sv)` — 单个服务器卡片。
fn mcp_card(sv: &Value) -> String {
    let id = util::vstr(sv, "id");
    let st = util::vget(&mcp_status(), &id);
    let busy = mcp_busy().get(&id).is_some();
    let enabled = util::vbool(sv, "enabled", true);
    let ty = util::vstr(sv, "type").to_lowercase();
    let type_ = if is_http(&ty) { "http" } else { "stdio" };
    let raw_err = st.get("error").map(js_str).unwrap_or_default();
    let transitional = raw_err == "(连接中…)"
        || raw_err == "配置已更新"
        || raw_err == "已禁用"
        || raw_err == "已移除"
        || raw_err == "已停用";
    let connecting = busy || raw_err == "(连接中…)";
    let connected = st.get("connected").and_then(|x| x.as_bool()).unwrap_or(false);
    let (cls, state) = if !enabled {
        ("off", i18n::t("mcp_state_disabled"))
    } else if connected {
        ("ok", i18n::t("mcp_state_connected"))
    } else if connecting {
        ("run", i18n::t("mcp_state_connecting"))
    } else if !raw_err.is_empty() && !transitional {
        ("err", i18n::t("mcp_state_failed"))
    } else {
        ("off", i18n::t("mcp_state_idle"))
    };

    let tools = st
        .get("tools")
        .and_then(|x| x.as_array())
        .cloned()
        .unwrap_or_default();
    let mut meta: Vec<String> = Vec::new();
    if connected && !tools.is_empty() {
        meta.push(i18n::tf("mcp_tools_n", &[("n", &tools.len().to_string())]));
    } else if connected {
        meta.push(i18n::t("mcp_no_tools"));
    }
    let timeout_sec = (util::vnum(sv, "timeout_ms", 60000.0) / 1000.0).round() as i64;
    meta.push(i18n::tf("mcp_timeout_s", &[("n", &timeout_sec.to_string())]));
    let env_n = mcp_pairs(&util::vget(sv, "env")).len();
    let hdr_n = mcp_pairs(&util::vget(sv, "headers")).len();
    if type_ == "stdio" && env_n > 0 {
        meta.push(i18n::tf("mcp_env_n", &[("n", &env_n.to_string())]));
    }
    if type_ == "http" && hdr_n > 0 {
        meta.push(i18n::tf("mcp_headers_n", &[("n", &hdr_n.to_string())]));
    }

    let cmd = if type_ == "http" {
        util::vstr(sv, "url")
    } else {
        let args = util::varr(sv, "args")
            .iter()
            .map(js_str)
            .collect::<Vec<_>>()
            .join(" ");
        let mut c = util::vstr(sv, "command");
        if !args.is_empty() {
            c.push(' ');
            c.push_str(&args);
        }
        c.trim().to_string()
    };
    let err = if enabled && !raw_err.is_empty() && !transitional && !connecting {
        raw_err.clone()
    } else {
        String::new()
    };

    let tools_html = if connected && !tools.is_empty() {
        let pf = mcp_prefix(sv);
        let items = tools
            .iter()
            .map(|x| format!("<span class=\"mcp-tool\">{}</span>", util::esc(&format!("{pf}{}", js_str(x)))))
            .collect::<Vec<_>>()
            .join("");
        format!("<div class=\"mcp-tools\">{items}</div>")
    } else {
        String::new()
    };

    let conn_label = if connected {
        i18n::t("mcp_reconnect")
    } else if connecting {
        i18n::t("mcp_connecting_btn")
    } else {
        i18n::t("mcp_connect")
    };
    let conn_disabled = if !enabled || busy { " disabled" } else { "" };
    let cmd_html = if cmd.is_empty() {
        String::new()
    } else {
        format!("<div class=\"mcp-cmd\">{}</div>", util::esc(&cmd))
    };
    let err_html = if err.is_empty() {
        String::new()
    } else {
        format!("<div class=\"mcp-err\">{}</div>", util::esc(&err))
    };
    let meta_html = meta
        .iter()
        .map(|x| format!("<span>{}</span>", util::esc(x)))
        .collect::<Vec<_>>()
        .join("");
    let ico_name = if type_ == "http" { "globe" } else { "terminal" };
    format!(
        r#"<div class="mcpc" data-mcp-card="{id}"><div class="mcp-sum">
<div class="mcp-ic {http_cls}{on_cls}">{ico}</div>
<div class="mcp-info">
<div class="mcp-hd"><b>{name}</b><span class="mcp-id">{id}</span><span class="mcp-bdg t">{type_l}</span><span class="mcp-bdg {cls}">{state}</span></div>
{cmd_html}
<div class="mcp-meta">{meta_html}</div>
{err_html}
{tools_html}
</div>
<div class="mcp-acts">
<button class="tg mcp-act-tg{en_on}" data-mcp-tg="{id}" title="{enabled_l}"></button>
<button class="btn conn" data-mcp-connect="{id}"{conn_disabled}>{plug}<span>{conn_label}</span></button>
<button class="ib" data-mcp-edit="{id}" title="{edit_t}">{edit}</button>
<button class="ib danger" data-mcp-del="{id}" title="{del_t}">{trash}</button>
</div>
</div></div>"#,
        id = util::esc(&id),
        http_cls = if type_ == "http" { "http " } else { "" },
        on_cls = if connected { "on" } else { "" },
        ico = icons::ic(ico_name),
        name = util::esc(&if !util::vstr(sv, "name").is_empty() {
            util::vstr(sv, "name")
        } else {
            id.clone()
        }),
        type_l = if type_ == "http" { "HTTP" } else { "stdio" },
        state = util::esc(&state),
        meta_html = meta_html,
        en_on = if enabled { " on" } else { "" },
        enabled_l = util::esc(&i18n::t("mcp_f_enabled")),
        conn_label = util::esc(&conn_label),
        plug = icons::ic("plug"),
        edit_t = util::esc(&i18n::t("mcp_tooltip_edit")),
        edit = icons::ic("edit"),
        del_t = util::esc(&i18n::t("mcp_tooltip_delete")),
        trash = icons::ic("trash"),
    )
}

/// `mcpPaintStats()` — 顶部连接数 / 总数 / 工具数统计。
fn mcp_paint_stats() {
    let servers = mcp_servers();
    let connected = servers
        .iter()
        .filter(|x| {
            let st = util::vget(&mcp_status(), &util::vstr(x, "id"));
            st.get("connected").and_then(|x| x.as_bool()).unwrap_or(false)
        })
        .count();
    let tools: usize = servers
        .iter()
        .map(|x| {
            let st = util::vget(&mcp_status(), &util::vstr(x, "id"));
            st.get("tools")
                .and_then(|t| t.as_array())
                .map(|a| a.len())
                .unwrap_or(0)
        })
        .sum();
    let set = |id: &str, v: usize| {
        if let Some(el) = dom::by_id(id) {
            dom::text(&el, &v.to_string());
        }
    };
    set("mcp-st-conn", connected);
    set("mcp-st-total", servers.len());
    set("mcp-st-tools", tools);
    if let Some(chip) = dom::by_id("mcp-st-conn-chip") {
        dom::cls(&chip, "ok", connected > 0);
    }
}

/// `mcpDraw()` — 重绘服务器列表（编辑器或卡片）。
fn mcp_draw() {
    let body = match dom::by_id("mcplist") {
        Some(b) => b,
        None => return,
    };
    mcp_paint_stats();
    if !mcp_loaded() && mcp_edit().is_none() {
        let html = if !mcp_load_err().is_empty() {
            format!("<div class=\"sknone\">{}</div>", util::esc(&mcp_load_err()))
        } else {
            format!("<div class=\"sknone\">{}</div>", util::esc(&i18n::t("mcp_loading")))
        };
        dom::html(&body, &html);
        return;
    }
    let mut h = String::new();
    let adding = mcp_edit().as_ref().map(|e| e.mode == "new").unwrap_or(false);
    if adding {
        h.push_str(&mcp_editor_html());
    }
    let servers = mcp_servers();
    if servers.is_empty() {
        if !adding {
            h.push_str(&format!(
                "<div class=\"mcp-empty\"><div class=\"big\">{plug}</div><b>{title}</b><p>{desc}</p><button class=\"btn\" data-mcp-add=\"1\">{plus}<span>{first}</span></button></div>",
                plug = icons::ic("plug"),
                title = util::esc(&i18n::t("mcp_empty_title")),
                desc = util::esc(&i18n::t("mcp_empty_desc")),
                plus = icons::ic("plus"),
                first = util::esc(&i18n::t("mcp_add_first")),
            ));
        }
    } else {
        let edit_id = mcp_edit()
            .as_ref()
            .filter(|e| e.mode == "edit")
            .map(|e| e.id.clone());
        for sv in &servers {
            let sid = util::vstr(sv, "id");
            let card = if edit_id.as_deref() == Some(sid.as_str()) {
                mcp_editor_html()
            } else {
                mcp_card(sv)
            };
            h.push_str(&card);
        }
    }
    dom::html(&body, &h);
}

/// `mcpSchedulePoll()` — 4 秒后轮询刷新状态（页面已离开时不排程）。
fn mcp_schedule_poll() {
    if mcp_poll() != 0 {
        dom::clear_timeout(mcp_poll());
    }
    if dom::by_id("mcplist").is_none() {
        return;
    }
    let id = dom::set_timeout(4000, || {
        if dom::by_id("mcplist").is_some() {
            api::spawn(async { mcp_load().await });
        }
    });
    set_mcp_poll(id);
}

// ------------------------------------------------------------------ 数据加载 / 操作

/// `mcpLoad()` — 拉取服务器配置与连接状态，带竞态令牌。
pub async fn mcp_load() {
    let seq = MCP_LOAD_SEQ.with(|c| {
        let v = c.get() + 1;
        c.set(v);
        v
    });
    match api::get("/mcp").await {
        Ok(d) => {
            if seq != MCP_LOAD_SEQ.with(|c| c.get()) {
                return;
            }
            let servers = util::varr(&d, "servers");
            let mut status = json!({});
            for x in util::varr(&d, "status") {
                let id = util::vstr(&x, "id");
                if let Some(o) = status.as_object_mut() {
                    o.insert(id, x);
                }
            }
            set_mcp_servers(servers);
            set_mcp_status(status);
            set_mcp_loaded(true);
            set_mcp_load_err(String::new());
            if mcp_edit().is_none() && dom::by_id("mcplist").is_some() {
                mcp_draw();
            } else {
                mcp_paint_stats();
            }
        }
        Err(e) => {
            if seq != MCP_LOAD_SEQ.with(|c| c.get()) {
                return;
            }
            if !mcp_loaded() {
                set_mcp_load_err(e);
                if dom::by_id("mcplist").is_some() && mcp_edit().is_none() {
                    mcp_draw();
                }
            }
        }
    }
    if seq == MCP_LOAD_SEQ.with(|c| c.get()) {
        mcp_schedule_poll();
    }
}

/// `mcpConnect(id)` — 手动触发一次连接。
pub async fn mcp_connect(id: &str) {
    if mcp_busy().get(id).is_some() {
        return;
    }
    if !mcp_servers().iter().any(|x| util::vstr(x, "id") == id) {
        return;
    }
    with_mcp_busy(|b| {
        if let Some(o) = b.as_object_mut() {
            o.insert(id.to_string(), json!("connect"));
        }
    });
    mcp_draw();
    match api::post("/mcp/connect", json!({ "id": id })).await {
        Ok(r) => {
            let st = util::varr(&r, "status")
                .into_iter()
                .find(|x| util::vstr(x, "id") == id);
            if let Some(st) = st {
                if st.get("connected").and_then(|x| x.as_bool()).unwrap_or(false) {
                    let n = st
                        .get("tools")
                        .and_then(|t| t.as_array())
                        .map(|a| a.len())
                        .unwrap_or(0);
                    ui_kit::toast(&i18n::tf("mcp_ok", &[("n", &n.to_string())]));
                } else if let Some(e) = st.get("error") {
                    ui_kit::toast(&js_str(e));
                }
            }
        }
        Err(e) => ui_kit::toast(&e),
    }
    with_mcp_busy(|b| {
        if let Some(o) = b.as_object_mut() {
            o.remove(id);
        }
    });
    mcp_load().await;
}

/// `mcpToggle(id)` — 启用 / 禁用服务器；重新启用时自动连接。
pub async fn mcp_toggle(id: &str) {
    if mcp_busy().get(id).is_some() {
        return;
    }
    let sv = match mcp_servers().into_iter().find(|x| util::vstr(x, "id") == id) {
        Some(s) => s,
        None => return,
    };
    let next = !util::vbool(&sv, "enabled", true);
    with_mcp_busy(|b| {
        if let Some(o) = b.as_object_mut() {
            o.insert(id.to_string(), json!("toggle"));
        }
    });
    mcp_draw();
    match api::get("/mcp").await {
        Ok(d) => {
            let fresh: Vec<Value> = util::varr(&d, "servers")
                .into_iter()
                .map(|x| {
                    if util::vstr(&x, "id") == id {
                        let mut o = x.as_object().cloned().unwrap_or_default();
                        o.insert("enabled".into(), json!(next));
                        Value::Object(o)
                    } else {
                        x
                    }
                })
                .collect();
            match api::post("/mcp", json!({ "servers": fresh })).await {
                Ok(_) => {
                    if next {
                        if let Err(err) = api::post("/mcp/connect", json!({ "id": id })).await {
                            ui_kit::toast(&i18n::tf(
                                "mcp_toggle_connect_fail",
                                &[("e", &err)],
                            ));
                        }
                    }
                }
                Err(e) => ui_kit::toast(&e),
            }
        }
        Err(e) => ui_kit::toast(&e),
    }
    with_mcp_busy(|b| {
        if let Some(o) = b.as_object_mut() {
            o.remove(id);
        }
    });
    mcp_load().await;
}

/// `mcpDelete(id)` — 确认后删除服务器。
pub async fn mcp_delete(id: &str) {
    let id = id.to_string();
    let sv = match mcp_servers().into_iter().find(|x| util::vstr(x, "id") == id) {
        Some(s) => s,
        None => return,
    };
    let label = if !util::vstr(&sv, "name").is_empty() {
        util::vstr(&sv, "name")
    } else {
        id.clone()
    };
    ui_kit::confirm_box(
        &i18n::tf("mcp_del_confirm", &[("n", &label)]),
        move |ok| {
            if !ok {
                return;
            }
            let id = id.clone();
            api::spawn(async move {
                match api::get("/mcp").await {
                    Ok(d) => {
                        let fresh: Vec<Value> = util::varr(&d, "servers")
                            .into_iter()
                            .filter(|x| util::vstr(x, "id") != id)
                            .collect();
                        match api::post("/mcp", json!({ "servers": fresh })).await {
                            Ok(_) => {
                                ui_kit::toast(&i18n::t("mcp_deleted"));
                                if mcp_edit().as_ref().map(|e| e.id == id).unwrap_or(false) {
                                    set_mcp_edit(None);
                                }
                            }
                            Err(e) => ui_kit::toast(&e),
                        }
                    }
                    Err(e) => ui_kit::toast(&e),
                }
                mcp_load().await;
            });
        },
    );
}

/// 对象合并：`Object.assign({}, base, over)`，over 覆盖 base。
fn merge_value(base: &Value, over: &Value) -> Value {
    let mut o = base.as_object().cloned().unwrap_or_default();
    if let Some(ov) = over.as_object() {
        for (k, v) in ov {
            o.insert(k.clone(), v.clone());
        }
    }
    Value::Object(o)
}

/// 保存结束后复位保存按钮（旧 finally 块）。
fn finish_save() {
    with_mcp_busy(|b| {
        if let Some(o) = b.as_object_mut() {
            o.insert("__save".into(), json!(false));
        }
    });
    if let Some(b) = dom::qs("[data-mcp-save]") {
        dom::set_disabled(&b, false);
        dom::text(&b, &i18n::t("mcp_save_btn"));
    }
}

/// `mcpSave()` — 校验表单并保存（新建 / 编辑），成功后按需自动连接。
pub async fn mcp_save() {
    let ed = match mcp_edit() {
        Some(e) => e,
        None => return,
    };
    if mcp_busy().get("__save").is_some() {
        return;
    }
    let z = settings::s().lang == "zh";
    let name = ed.name.trim().to_string();
    if name.is_empty() {
        ui_kit::toast(&i18n::t("mcp_need_name"));
        return;
    }
    let id_raw = ed.id.trim().to_lowercase();
    if ed.mode == "new" && !id_raw.is_empty() && !id_valid(&id_raw) {
        ui_kit::toast(if z {
            "服务器 ID 只能包含小写字母、数字、- 和 _"
        } else {
            "Server ID may only contain lowercase letters, digits, - and _"
        });
        return;
    }
    let type_ = if ed.type_ == "http" { "http" } else { "stdio" };
    let mut command = String::new();
    let mut url = String::new();
    let mut args: Vec<String> = Vec::new();
    let mut env: Vec<(String, String)> = Vec::new();
    let mut headers: Vec<(String, String)> = Vec::new();
    if type_ == "stdio" {
        command = ed.command.trim().to_string();
        if command.is_empty() {
            ui_kit::toast(&i18n::t("mcp_need_cmd"));
            return;
        }
        args = mcp_parse_args(&ed.args_text);
        env = match mcp_parse_kv(&ed.env_text) {
            Some(e) => e,
            None => return,
        };
    } else {
        url = ed.url.trim().to_string();
        if !url_is_http(&url) {
            ui_kit::toast(&i18n::t("mcp_need_url"));
            return;
        }
        headers = match mcp_parse_kv(&ed.headers_text) {
            Some(h) => h,
            None => return,
        };
    }
    let raw_timeout = ed.timeout_sec.parse::<f64>().unwrap_or(60.0);
    let timeout_sec = if raw_timeout <= 0.0 { 60.0 } else { raw_timeout }
        .clamp(1.0, 300.0) as i64;
    let rec = json!({
        "id": if ed.mode == "edit" { ed.id.clone() } else { id_raw.clone() },
        "name": name,
        "type": type_,
        "command": command,
        "args": args,
        "env": env,
        "url": url,
        "headers": headers,
        "enabled": ed.enabled,
        "timeout_ms": timeout_sec * 1000,
    });

    with_mcp_busy(|b| {
        if let Some(o) = b.as_object_mut() {
            o.insert("__save".into(), json!(true));
        }
    });
    mcp_draw();

    match api::get("/mcp").await {
        Ok(d) => {
            let mut fresh = util::varr(&d, "servers");
            let before: HashSet<String> = fresh.iter().map(|x| util::vstr(x, "id")).collect();
            let mut saved_id = rec.get("id").map(js_str).unwrap_or_default();

            if ed.mode == "edit" {
                let idx = fresh.iter().position(|x| util::vstr(x, "id") == ed.id);
                match idx {
                    Some(i) => fresh[i] = merge_value(&fresh[i], &rec),
                    None => {
                        ui_kit::toast(&i18n::t("mcp_gone"));
                        finish_save();
                        return;
                    }
                }
            } else {
                if !id_raw.is_empty() && fresh.iter().any(|x| util::vstr(x, "id") == id_raw) {
                    let msg = if z {
                        format!("服务器 ID「{id_raw}」已存在，请换一个")
                    } else {
                        format!("Server ID “{id_raw}” already exists")
                    };
                    ui_kit::toast(&msg);
                    finish_save();
                    return;
                }
                fresh.push(rec.clone());
            }

            if let Err(e) = api::post("/mcp", json!({ "servers": fresh })).await {
                ui_kit::toast(&e);
                finish_save();
                return;
            }

            let mut saved_enabled = ed.enabled;
            if ed.mode == "new" {
                if let Ok(after) = api::get("/mcp").await {
                    if let Some(created) = util::varr(&after, "servers")
                        .into_iter()
                        .find(|x| !before.contains(&util::vstr(x, "id")))
                    {
                        saved_id = util::vstr(&created, "id");
                        saved_enabled = util::vbool(&created, "enabled", true);
                    }
                }
            }

            set_mcp_edit(None);
            with_mcp_busy(|b| {
                if let Some(o) = b.as_object_mut() {
                    o.insert("__save".into(), json!(false));
                }
            });
            mcp_load().await;

            if saved_enabled && !saved_id.is_empty() {
                let st = util::vget(&mcp_status(), &saved_id);
                if !st.get("connected").and_then(|x| x.as_bool()).unwrap_or(false) {
                    if let Err(err) = api::post("/mcp/connect", json!({ "id": saved_id })).await {
                        ui_kit::toast(&i18n::tf("mcp_saved_connect_fail", &[("e", &err)]));
                        mcp_load().await;
                        finish_save();
                        return;
                    }
                }
            }
            ui_kit::toast(&i18n::t("mcp_saved"));
            mcp_load().await;
        }
        Err(e) => ui_kit::toast(&e),
    }
    finish_save();
}

// ------------------------------------------------------------------ 页面挂载

/// `renderMcpPage(host)` — 渲染 MCP 管理页并绑定点击 / 输入 / 键盘事件。
pub fn render_mcp_page(host: &El) {
    set_mcp_edit(None);
    set_mcp_loaded(false);
    set_mcp_load_err(String::new());
    if mcp_poll() != 0 {
        dom::clear_timeout(mcp_poll());
    }
    let z = settings::s().lang == "zh";

    let stat_chip = |id: &str, label_key: &str, chip_id: &str| -> String {
        let label = util::esc(&i18n::t(label_key));
        let num = format!("<b id=\"{id}\">0</b>");
        let chip = if chip_id.is_empty() {
            String::new()
        } else {
            format!(" id=\"{chip_id}\"")
        };
        let inner = if z {
            format!("<span>{label}</span>{num}")
        } else {
            format!("{num}<span>{label}</span>")
        };
        format!("<span class=\"mpst\"{chip}>{inner}</span>")
    };

    let head = sp_head(
        &i18n::t("mcpT"),
        &i18n::t("mcpH"),
        &format!(
            "<button class=\"mp-add\" data-mcp-add=\"1\">{plus}<span>{add}</span></button>",
            plus = icons::ic("plus"),
            add = util::esc(&i18n::t("mcp_add")),
        ),
    );
    let html = format!(
        r#"<div class="mcppg" style="padding:38px 44px 60px">{head}
<div class="mcp-ban">{wand}<div><b>{ai_t}</b><span>{ai_d}</span></div></div>
<div class="mcptb">{chip1}{chip2}{chip3}<span class="fl"></span><button class="btn" data-mcp-refresh="1">{refresh}<span>{refresh_l}</span></button></div>
<div id="mcplist"><div class="sknone">{loading}</div></div></div>"#,
        head = head,
        wand = icons::ic("wand"),
        ai_t = util::esc(&i18n::t("mcp_ai_title")),
        ai_d = util::esc(&i18n::t("mcp_ai_desc")),
        chip1 = stat_chip("mcp-st-conn", "mcp_stat_connected", "mcp-st-conn-chip"),
        chip2 = stat_chip("mcp-st-total", "mcp_stat_total", ""),
        chip3 = stat_chip("mcp-st-tools", "mcp_stat_tools", ""),
        refresh = icons::ic("refresh"),
        refresh_l = util::esc(&i18n::t("mcp_refresh")),
        loading = util::esc(&i18n::t("mcp_loading")),
    );
    dom::html(host, &html);

    // 点击委托：旧 host.onclick = fn（属性赋值，重复进入不叠加）。
    let click_cb: Closure<dyn Fn(web_sys::Event)> = Closure::new(move |ev: web_sys::Event| {
        if dom::by_id("mcplist").is_none() {
            return;
        }
        let target = match dom::target_el(&ev) {
            Some(t) => t,
            None => return,
        };
        let g = |sel: &str| dom::closest(&target, sel);

        if g("[data-mcp-add]").is_some() {
            if mcp_edit().is_some() {
                return;
            }
            set_mcp_edit(Some(mcp_new_edit()));
            mcp_draw();
            if let Some(inp) = dom::qs(".mcpc.ed [data-mf=\"name\"]") {
                dom::focus(&inp);
            }
            return;
        }
        if let Some(b) = g("[data-mcp-refresh]") {
            dom::add_cls(&b, "spin");
            let b2 = b.clone();
            api::spawn(async move {
                mcp_load().await;
                dom::set_timeout(500, move || dom::rm_cls(&b2, "spin"));
            });
            return;
        }
        if g("[data-mcp-cancel]").is_some() {
            set_mcp_edit(None);
            mcp_draw();
            return;
        }
        if g("[data-mcp-save]").is_some() {
            api::spawn(async { mcp_save().await });
            return;
        }
        if let Some(ty) = g("[data-mcp-type]") {
            if let Some(mut e) = mcp_edit() {
                let t = dom::data(&ty, "mcp-type");
                e.type_ = if t == "http" { "http".into() } else { "stdio".into() };
                set_mcp_edit(Some(e));
                mcp_draw();
            }
            return;
        }
        if g("[data-mcp-en]").is_some() {
            if let Some(mut e) = mcp_edit() {
                e.enabled = !e.enabled;
                set_mcp_edit(Some(e));
                mcp_draw();
            }
            return;
        }
        if let Some(eb) = g("[data-mcp-edit]") {
            let sid = dom::data(&eb, "mcp-edit");
            let sv = match mcp_servers().into_iter().find(|x| util::vstr(x, "id") == sid) {
                Some(s) => s,
                None => return,
            };
            set_mcp_edit(Some(mcp_edit_from(&sv)));
            mcp_draw();
            if let Some(form) = dom::qs(".mcpc.ed") {
                dom::scroll_into_view(&form, "nearest");
            }
            return;
        }
        if let Some(cn) = g("[data-mcp-connect]") {
            let id = dom::data(&cn, "mcp-connect");
            api::spawn(async move { mcp_connect(&id).await });
            return;
        }
        if let Some(tg) = g("[data-mcp-tg]") {
            let id = dom::data(&tg, "mcp-tg");
            api::spawn(async move { mcp_toggle(&id).await });
            return;
        }
        if let Some(dl) = g("[data-mcp-del]") {
            let id = dom::data(&dl, "mcp-del");
            api::spawn(async move { mcp_delete(&id).await });
            return;
        }
    });
    let _ = js_sys::Reflect::set(
        host,
        &JsValue::from_str("onclick"),
        click_cb.as_ref(),
    );

    // 输入：旧 host.oninput = fn，回填到表单快照。
    let input_cb: Closure<dyn Fn(web_sys::Event)> = Closure::new(move |ev: web_sys::Event| {
        let mut e = match mcp_edit() {
            Some(e) => e,
            None => return,
        };
        let t = match dom::target_el(&ev) {
            Some(t) => t,
            None => return,
        };
        let f = dom::data(&t, "mf");
        if f.is_empty() {
            return;
        }
        let v = dom::val(&t);
        match f.as_str() {
            "name" => e.name = v,
            "id" => e.id = v,
            "command" => e.command = v,
            "argsText" => e.args_text = v,
            "envText" => e.env_text = v,
            "url" => e.url = v,
            "headersText" => e.headers_text = v,
            "timeoutSec" => e.timeout_sec = v,
            _ => {}
        }
        set_mcp_edit(Some(e));
    });
    let _ = js_sys::Reflect::set(
        host,
        &JsValue::from_str("oninput"),
        input_cb.as_ref(),
    );
    HOST_CBS.with(|c| {
        let mut v = c.borrow_mut();
        v.clear();
        v.push(Box::new(click_cb));
        v.push(Box::new(input_cb));
    });

    // 键盘：旧 host.onkeydown = fn；Esc 取消编辑；Ctrl/Cmd+Enter 保存。
    let key_cb: Closure<dyn Fn(web_sys::KeyboardEvent)> = Closure::new(move |ev: web_sys::KeyboardEvent| {
        if dom::by_id("mcplist").is_none() {
            return;
        }
        let key = dom::key_of(&ev);
        if key == "Escape" {
            if mcp_edit().is_some() {
                set_mcp_edit(None);
                mcp_draw();
            }
            return;
        }
        if key == "Enter" && (ev.ctrl_key() || ev.meta_key()) && mcp_edit().is_some() {
            let t = match dom::target_el(&ev) {
                Some(t) => t,
                None => return,
            };
            let tag = t.tag_name().to_uppercase();
            let is_input = tag == "TEXTAREA" || (tag == "INPUT" && !dom::data(&t, "mf").is_empty());
            if is_input {
                dom::prevent(&ev);
                api::spawn(async { mcp_save().await });
            }
        }
    });
    let _ = js_sys::Reflect::set(
        host,
        &JsValue::from_str("onkeydown"),
        key_cb.as_ref(),
    );
    KEY_CBS.with(|c| {
        let mut v = c.borrow_mut();
        v.clear();
        v.push(Box::new(key_cb));
    });

    mcp_draw();
    api::spawn(async { mcp_load().await });
}

// ------------------------------------------------------------------ srp 辅助（renderSearchPage 复用）

/// `srpName(kind)` — 搜索供应商显示名。
pub fn srp_name(kind: &str) -> String {
    match kind {
        "anysearch" => "AnySearch".into(),
        "deepseek" => "DeepSeek".into(),
        "engines" => i18n::t("srp_n_engines"),
        other => other.into(),
    }
}

/// `srpDefaultKind()` — 当前默认供应商对应的 kind（multi → engines）。
pub fn srp_default_kind() -> String {
    match settings::s().spref.as_str() {
        "anysearch" => "anysearch".into(),
        "deepseek" => "deepseek".into(),
        "multi" => "engines".into(),
        _ => String::new(),
    }
}

/// `srpIco(kind)` — 供应商渐变首字母图标。
pub fn srp_ico(kind: &str) -> String {
    let g = match kind {
        "anysearch" => "linear-gradient(140deg,#2f7bff,#6d5cff)",
        "deepseek" => "linear-gradient(140deg,#4d6bfe,#2aa7ff)",
        _ => "linear-gradient(140deg,#ff8a3d,#ff5c5c)",
    };
    let letter = srp_name(kind).chars().next().unwrap_or('?').to_uppercase().to_string();
    format!(
        "<span class=\"srp-ico\" style=\"background:{g}\">{}</span>",
        util::esc(&letter)
    )
}

/// 模块顶层接线（旧段内无可执行顶层语句）。
pub fn init() {}
