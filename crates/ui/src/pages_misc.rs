//! pages_misc — port of legacy-js.txt 15401–16316:
//! `renderSearchPage`, `renderVoicePage`, `panel`, plus the settings-page state
//! constants (`TAB` `TGRP` `SW` `SC` `TAB_KW` …) and small helpers.

use crate::api;
use crate::dom::{self, El};
use crate::i18n;
use crate::icons;
use crate::md;
use crate::settings;
use crate::state;
use crate::stream;
use crate::ui_kit;
use crate::util;
use serde_json::{json, Value};
use std::rc::Rc;
use wasm_bindgen::JsCast;
use web_sys::{CanvasRenderingContext2d, HtmlCanvasElement, HtmlElement, HtmlImageElement, HtmlInputElement};

// --------------------------------------------------------------------------
// Top-level state (legacy JS `let tab`, `pvs`, `vPoll`, `SRP_PICK`)
// --------------------------------------------------------------------------

crate::gcell!(cur_tab: String = "g".into());
crate::gcell!(pvs: Option<Rc<stream::Sig>> = None);
crate::gcell!(v_poll: Option<i32> = None);
crate::gcell!(srv_poll: Option<i32> = None);
crate::gcell!(srp_pick: bool = false);

// --------------------------------------------------------------------------
// Settings state constants
// --------------------------------------------------------------------------

/// Legacy `TAB` — top-level settings tab ids.
pub const TAB: [&str; 16] = [
    "g", "s", "v", "net", "a", "bg", "n", "m", "p", "ws", "phone", "mem", "u", "d", "arch", "ab",
];

/// Legacy `TGRP` — nav groups: key + tab ids.
pub fn tgrp() -> Vec<(&'static str, Vec<&'static str>)> {
    vec![
        ("s_base", vec!["g", "s", "v", "net", "ws", "phone"]),
        ("s_pers", vec!["a", "bg", "n"]),
        ("s_agent", vec!["sp", "inj", "m", "p", "mem", "mcp", "hk", "bh"]),
        ("s_data", vec!["u", "d", "arch"]),
        ("s_about", vec!["ab"]),
    ]
}

/// Legacy `SW` — accent color swatches.
pub fn sw() -> [&'static str; 6] {
    ["#d97757", "#6a9bcc", "#788c5d", "#9b87f5", "#d4637a", "#c9a227"]
}

/// Legacy `PK` — permission modes.
pub const PK: [&str; 3] = ["ask", "ws", "full"];

/// Legacy `SP_PAD` — page padding inline style.
pub const SP_PAD: &str = "padding:38px 44px 60px";

/// Legacy `SRP_KINDS` — known search provider kinds.
pub const SRP_KINDS: [&str; 3] = ["anysearch", "deepseek", "engines"];

/// Legacy `TAB_KW` — search keywords per tab.
pub fn tab_kw(k: &str) -> &'static str {
    match k {
        "sp" => "提示词 系统提示词 变量 占位符 模板 昵称 助手名 prompt system variable placeholder template",
        "inj" => "注入 提示词注入 模式注入 优先级 位置 injection priority position mode",
        "g" => "名字 语言 偏好 思考 思考强度 工具 工具调用 关闭 后台 托盘 退出 记住 name prompt lang tool think close background tray quit",
        "s" => "搜索 密钥 key deepseek anysearch 供应商 搜索接口 pref",
        "v" => "voice 语音 麦克风 转写 asr whisper sherpa sensevoice deepseek 录音 离线 云端",
        "a" => "主题 深色 浅色 字体 字号 宽度 强调色 配色 侧栏 theme font size width accent",
        "m" => "模型 供应商 api key base url provider anthropic deepseek ollama 智谱 model",
        "p" => "权限 文件 工具 命令 规则 允许 禁止 permission mode 接管 电脑 desktop takeover 鼠标 键盘",
        "ws" => "工作区 目录 文件夹 项目 切换 添加 workspace directory folder project switch add",
        "phone" => "手机 配对 二维码 远程 连接 扫码 phone pairing qr remote connect",
        "n" => "动画 流式 逐字 浮起 上移 位移 延迟 速度 模糊 原版 样式 animation stream blur stagger rise translate style",
        "bg" => "背景 底图 壁纸 图片 模糊 亮度 透明度 缩放 wallpaper background image blur brightness opacity",
        "net" => "网络 代理 proxy http https 证书",
        "d" => "数据 保留 清理 删除 data retention cleanup",
        "arch" => "归档 已归档 取消归档 恢复 archive archived restore unarchive",
        "mem" => "记忆 偏好 记住 memory pref project fact 添加 删除",
        "u" => "用量 统计 token 热力图 趋势 缓存 会话 活跃 usage",
        _ => "",
    }
}

// --------------------------------------------------------------------------
// SC row descriptor (legacy `SC` object entries)
// --------------------------------------------------------------------------

/// One settings row. Fields mirror the legacy plain object on `SC[tab]`.
#[derive(Clone, Default)]
pub struct Row {
    pub k: String,
    pub t: String,
    pub l: String,
    pub h: String,
    pub o: Vec<Value>,
    /// options are bare values (not [value, label] tuples)
    pub i: bool,
    /// i18n label prefix when `i`
    pub p: String,
    /// desktop-only row
    pub d: bool,
    /// coerce value to number
    pub num: bool,
    pub min: f64,
    pub max: f64,
    pub step: f64,
    pub u: String,
    /// visibility tag: "" / "rise" / "blur"
    pub when: String,
}

impl Row {
    fn new(k: &str, t: &str) -> Self {
        Row { k: k.into(), t: t.into(), ..Default::default() }
    }
    fn label(mut self, l: &str) -> Self { self.l = l.into(); self }
    fn hint(mut self, h: &str) -> Self { self.h = h.into(); self }
    fn opts(mut self, o: Vec<Value>) -> Self { self.o = o; self }
    fn bare(mut self, i: bool) -> Self { self.i = i; self }
    fn pref(mut self, p: &str) -> Self { self.p = p.into(); self }
    fn desktop(mut self, d: bool) -> Self { self.d = d; self }
    fn number(mut self, num: bool) -> Self { self.num = num; self }
    fn range(mut self, min: f64, max: f64, step: f64, u: &str) -> Self {
        self.min = min; self.max = max; self.step = step; self.u = u.into(); self
    }
    fn when(mut self, w: &str) -> Self { self.when = w.into(); self }
}

/// Legacy `SC` — rows per settings tab.
pub fn sc(tab: &str) -> Vec<Row> {
    match tab {
        "sp" | "inj" | "v" => Vec::new(),
        "g" => vec![
            Row::new("name", "tx").label("name").hint("nameh"),
            Row::new("lang", "seg").label("lang").opts(vec![json!("zh"), json!("English")]),
            Row::new("think", "tg").label("think"),
            Row::new("toolThink", "tg").label("toolThink").hint("toolThinkH"),
            Row::new("followupMode", "seg").label("followupMode").hint("followupModeH")
                .opts(vec![json!("queue"), json!("steer")]).bare(true).pref("fu_"),
            Row::new("enterMode", "seg").label("enterMode").hint("enterModeH")
                .opts(vec![json!("enter"), json!("ctrl")]).bare(true).pref("em_"),
            Row::new("closeAction", "seg").label("closeAction").hint("closeActionH")
                .opts(vec![json!("ask"), json!("background"), json!("quit")]).bare(true)
                .pref("ca_").desktop(true),
            Row::new("notify", "tg").label("notify").hint("notifyH"),
            Row::new("notifySound", "tg").label("notifySound").hint("notifySoundH"),
            Row::new("autoArchiveDays", "seg").label("autoArchive").hint("autoArchiveH")
                .opts(vec![json!(0), json!(3), json!(7), json!(14), json!(30)])
                .bare(true).pref("aar_").number(true),
            Row::new("prefs", "ta").label("prefs").hint("prefsh"),
            Row::new("", "sp"),
            Row::new("", "rs"),
        ],
        "s" => vec![
            Row::new("spref", "seg").label("sprefT").hint("sprefH")
                .opts(vec![json!("auto"), json!("anysearch"), json!("multi"), json!("deepseek")])
                .bare(true).pref("sp_"),
            Row::new("anysearchKey", "tx").label("ask").hint("askh"),
            Row::new("searchKey", "tx").label("dsk").hint("dskh"),
        ],
        "a" => vec![
            Row::new("theme", "th").label("theme"),
            Row::new("font", "seg").label("font").opts(vec![json!("serif"), json!("sans"), json!("mono")]).bare(true),
            Row::new("size", "rg").label("size").range(14.0, 20.0, 1.0, "px"),
            Row::new("uiSize", "rg").label("uiSize").range(11.0, 18.0, 1.0, "px"),
            Row::new("lineHeight", "rg").label("lineHeight").range(1.2, 2.4, 0.1, "×"),
            Row::new("codeSize", "rg").label("codeSize").range(10.0, 20.0, 1.0, "px"),
            Row::new("density", "seg").label("density")
                .opts(vec![json!("airy"), json!("cozy"), json!("compact")]).bare(true).pref("dens_"),
            Row::new("w", "rg").label("w").range(600.0, 960.0, 20.0, "px"),
            Row::new("accent", "sw").label("accent"),
            Row::new("side", "tg").label("side"),
            Row::new("codeLineNumbers", "tg").label("codeLN").hint("codeLNH"),
            Row::new("codeWrap", "tg").label("codeWrap").hint("codeWrapH"),
        ],
        "bg" => vec![
            Row::new("bgOn", "tg").label("bgOn").hint("bgOnH"),
            Row::new("", "bg"),
            Row::new("bgColor", "color").label("bgSolid").hint("bgSolidH"),
        ],
        "p" => vec![
            Row::new("perm", "rl").label("permT").hint("permH")
                .opts(PK.iter().map(|k| json!(k)).collect()),
            Row::new("lvl", "seg").label("lvlT").opts(vec![json!(0), json!(1), json!(2), json!(3)])
                .bare(true).pref("l"),
            Row::new("desktopAllow", "tg").label("pcAllow").hint("pcAllowH"),
            Row::new("", "rules").label("rulesT").hint("rulesH"),
            Row::new("", "profiles").label("profT").hint("profH"),
        ],
        "n" => vec![
            Row::new("animOff", "tg").label("animOff").hint("animOffH"),
            Row::new("blurOff", "tg").label("blurOff").hint("blurOffH"),
            Row::new("", "hd").label("anim_text"),
            Row::new("stream", "tg").label("stream"),
            Row::new("anim", "rg").label("animRate").hint("animRateH").range(0.25, 4.0, 0.05, "×"),
            Row::new("charAnim", "seg").label("charAnim").hint("charAnimH")
                .opts(vec![json!("rise"), json!("blur")]).bare(true).pref("char_"),
            Row::new("trStagger", "rg").label("trStagger").hint("trStaggerH")
                .range(0.0, 140.0, 5.0, "ms").when("rise"),
            Row::new("trDur", "rg").label("trDur").hint("trDurH")
                .range(300.0, 1600.0, 20.0, "ms").when("rise"),
            Row::new("trDist", "rg").label("trDist").hint("trDistH")
                .range(8.0, 64.0, 1.0, "px").when("rise"),
            Row::new("speed", "rg").label("speed").range(6.0, 120.0, 2.0, "ms").when("blur"),
            Row::new("cd", "rg").label("cd").range(200.0, 1600.0, 50.0, "ms").when("blur"),
            Row::new("blur", "rg").label("blur").range(0.0, 20.0, 1.0, "px").when("blur"),
            Row::new("sf", "rg").label("sf").range(1.0, 3.0, 0.1, "×").when("blur"),
            Row::new("", "pv"),
            Row::new("", "hd").label("anim_visual"),
            Row::new("glass", "tg").label("glassOn").hint("glassOnH").desktop(true),
            Row::new("glassLevel", "rg").label("glassLevel").hint("glassLevelH")
                .range(0.0, 100.0, 5.0, "%").desktop(true),
            Row::new("", "hd").label("anim_bgfx"),
            Row::new("bgOpacity", "rg").label("bgOpacity").range(0.0, 100.0, 1.0, "%"),
            Row::new("bgBlur", "rg").label("bgBlur").range(0.0, 40.0, 1.0, "px"),
            Row::new("bgBright", "rg").label("bgBright").range(20.0, 200.0, 5.0, "%"),
            Row::new("bgZoom", "rg").label("bgZoom").range(100.0, 300.0, 5.0, "%"),
            Row::new("bgX", "rg").label("bgX").range(0.0, 100.0, 1.0, "%"),
            Row::new("bgY", "rg").label("bgY").range(0.0, 100.0, 1.0, "%"),
        ],
        "mcp" => vec![Row::new("", "mcp").label("mcpT").hint("mcpH")],
        "hk" => vec![Row::new("", "hooks").label("hkT").hint("hkH")],
        "bh" => vec![
            Row::new("compactionEnabled", "tg").label("cmpEn").hint("cmpEnH"),
            Row::new("compactionPct", "rg").label("cmpPct").hint("cmpPctH").range(50.0, 95.0, 5.0, "%"),
            Row::new("askAutoResolve", "tg").label("askAuto").hint("askAutoH"),
            Row::new("keepAwake", "tg").label("keepAwake").hint("keepAwakeH"),
            Row::new("ctxWarnPct", "rg").label("ctxWarn").hint("ctxWarnH").range(50.0, 95.0, 5.0, "%"),
            Row::new("browserHeadless", "tg").label("bhHeadless").hint("bhHeadlessH"),
        ],
        "net" => vec![
            Row::new("httpProxy", "tx").label("proxy").hint("proxyH"),
            Row::new("httpNoProxy", "tx").label("noProxy").hint("noProxyH"),
            Row::new("modelIoLog", "tg").label("mioLog").hint("mioLogH"),
        ],
        "d" => vec![
            Row::new("sessionRetentionDays", "seg").label("retention").hint("retentionH")
                .opts(vec![json!(0), json!(7), json!(30), json!(90), json!(365)])
                .bare(true).pref("sr_").number(true),
            Row::new("", "exp").label("expAll").hint("expAllH"),
            Row::new("", "danger").label("dangerT").hint("dangerH"),
        ],
        "ab" => vec![
            Row::new("", "about").label("ab_app").hint("ab_apph"),
            Row::new("", "server").label("ab_srv").hint("ab_srvh"),
            Row::new("", "update").label("ab_upd").hint("ab_updh"),
        ],
        _ => Vec::new(),
    }
}

// --------------------------------------------------------------------------
// Small helpers
// --------------------------------------------------------------------------

fn s_obj() -> Value {
    serde_json::to_value(settings::s()).unwrap_or(Value::Null)
}
fn s_get(k: &str) -> Value {
    util::vget(&s_obj(), k)
}
fn s_set(k: &str, v: Value) {
    settings::set_s(|s| settings::merge_settings(s, &json!({ k: v })));
}

fn num(v: &Value) -> f64 {
    v.as_f64().unwrap_or(0.0)
}

fn id36(n: u64) -> String {
    const D: &[u8] = b"0123456789abcdefghijklmnopqrstuvwxyz";
    if n == 0 { return "0".into(); }
    let mut x = n;
    let mut out = String::new();
    while x > 0 {
        out.insert(0, D[(x % 36) as usize] as char);
        x /= 36;
    }
    out
}

fn set_class(el: &El, cls: &str) {
    if let Some(h) = el.dyn_ref::<HtmlElement>() {
        h.set_class_name(cls);
    }
}

fn row_visible(c: &Row) -> bool {
    if c.d && !dom::window_truthy("__PARABLE_DESKTOP") {
        return false;
    }
    match c.when.as_str() {
        "rise" => settings::s().char_anim == "rise",
        "blur" => settings::s().char_anim == "blur",
        _ => true,
    }
}

/// Legacy `spHead(title, desc, extra)`.
fn sp_head(title: &str, desc: &str, extra: &str) -> String {
    let d = if desc.is_empty() {
        String::new()
    } else {
        format!("<p>{}</p>", util::esc(desc))
    };
    format!(
        "<div class=\"hd\"><div><h2>{}</h2>{}</div>{}</div>",
        util::esc(title),
        d,
        extra
    )
}

/// Legacy `srpName(kind)`.
fn srp_name(kind: &str) -> String {
    match kind {
        "anysearch" => "AnySearch".into(),
        "deepseek" => "DeepSeek".into(),
        "engines" => i18n::t("srp_n_engines"),
        k => k.into(),
    }
}

/// Legacy `srpDefaultKind()`.
fn srp_default_kind() -> String {
    match settings::s().spref.as_str() {
        "anysearch" => "anysearch".into(),
        "deepseek" => "deepseek".into(),
        "multi" => "engines".into(),
        _ => String::new(),
    }
}

/// Legacy `srpIco(kind)`.
fn srp_ico(kind: &str) -> String {
    let g = match kind {
        "anysearch" => "linear-gradient(140deg,#2f7bff,#6d5cff)",
        "deepseek" => "linear-gradient(140deg,#4d6bfe,#2aa7ff)",
        _ => "linear-gradient(140deg,#ff8a3d,#ff5c5c)",
    };
    let letter = srp_name(kind).chars().next().unwrap_or('?').to_uppercase().to_string();
    format!("<span class=\"srp-ico\" style=\"background:{}\">{}</span>", g, letter)
}

/// Legacy `clearVPoll()`.
pub fn clear_v_poll() {
    if let Some(id) = v_poll() {
        dom::clear_interval(id);
    }
    set_v_poll(None);
}

// --------------------------------------------------------------------------
// Search provider page (legacy `renderSearchPage`)
// --------------------------------------------------------------------------

fn srp_card(p: &Value, idx: usize, list_len: usize, def: &str, first_enabled: Option<usize>) -> String {
    let kind = util::vstr(p, "kind");
    let name = util::vstr(p, "name");
    let enabled = util::truthy(&p.get("enabled").cloned().unwrap_or(json!(true)));
    let is_def = if !def.is_empty() {
        kind == def
    } else {
        first_enabled == Some(idx)
    };
    let key_field = if kind == "anysearch" {
        "anysearchKey"
    } else if kind == "deepseek" {
        "searchKey"
    } else {
        ""
    };
    let s = settings::s();
    let cfg = if !key_field.is_empty() {
        let cur = if key_field == "anysearchKey" { &s.anysearch_key } else { &s.search_key };
        let has = !cur.trim().is_empty();
        let label = i18n::t(if key_field == "anysearchKey" { "ask" } else { "dsk" });
        let ph = i18n::t(if has { "srp_key_set" } else { "srp_key_ph" });
        let mut row = format!(
            "<div class=\"srp-keyrow\"><span class=\"srp-kl\">{}</span><input class=\"tx srp-key\" type=\"password\" data-srp-key=\"{}\" placeholder=\"{}\" value=\"{}\" autocomplete=\"off\" spellcheck=\"false\">",
            util::esc(&label),
            key_field,
            util::esc(&ph),
            util::esc(cur)
        );
        if has {
            row.push_str(&format!(
                "<button class=\"btn ghost\" data-srp-clear=\"{}\">{}</button>",
                key_field,
                util::esc(&i18n::t("srp_key_clear"))
            ));
        }
        row.push_str("</div>");
        if kind == "anysearch" {
            row.push_str(&format!("<div class=\"srp-kh\">{}</div>", util::esc(&i18n::t("askh"))));
        }
        row
    } else {
        format!("<div class=\"srp-kh\">{}</div>", util::esc(&i18n::t("srp_nokey")))
    };

    let mut chips = format!("<span class=\"srp-chip\">provider: {}</span>", util::esc(&kind));
    if is_def {
        chips.push_str(&format!("<span class=\"srp-chip srp-def\">{}</span>", util::esc(&i18n::t("srp_default"))));
    }
    if !enabled {
        chips.push_str(&format!(
            "<span class=\"srp-chip srp-off\">{} ✕</span>",
            util::esc(&i18n::t("srp_enabled"))
        ));
    }

    let acts = format!(
        "<div class=\"srp-acts\">\
        <button class=\"srp-ib\" data-srp-up=\"{}\" title=\"{}\"{}>↑</button>\
        <button class=\"srp-ib\" data-srp-down=\"{}\" title=\"{}\"{}>↓</button>\
        <button class=\"tg{}\" data-srp-tg=\"{}\" title=\"{}\" aria-label=\"{}\"></button>\
        <button class=\"srp-ib srp-del\" data-srp-del=\"{}\" title=\"{}\"{}>{}</button>\
        </div>",
        idx,
        util::esc(&i18n::t("srp_up")),
        if idx == 0 { " disabled" } else { "" },
        idx,
        util::esc(&i18n::t("srp_down")),
        if idx == list_len - 1 { " disabled" } else { "" },
        if enabled { " on" } else { "" },
        idx,
        util::esc(&i18n::t("srp_enabled")),
        util::esc(&i18n::t("srp_enabled")),
        idx,
        util::esc(&i18n::t("srp_del")),
        if list_len <= 1 { " disabled" } else { "" },
        icons::ic("trash")
    );

    let foot = if is_def {
        format!("<span class=\"srp-isdef\">✓ {}</span>", util::esc(&i18n::t("srp_default")))
    } else {
        format!(
            "<button class=\"btn srp-defbtn\" data-srp-def=\"{}\"{}>{}</button>",
            util::esc(&kind),
            if enabled { "" } else { " disabled" },
            util::esc(&i18n::t("srp_make_default"))
        )
    };

    format!(
        "<div class=\"srp-card{}\" data-srp-kind=\"{}\">\
        <div class=\"srp-top\">{}\
        <div class=\"srp-ttl\"><b>{}</b><span class=\"srp-chips\">{}</span></div>{acts}\
        </div>\
        <div class=\"srp-desc\">{}</div>\
        <div class=\"srp-cfg\">{}</div>\
        <div class=\"srp-foot\">{}</div>\
        </div>",
        if enabled { "" } else { " off" },
        util::esc(&kind),
        srp_ico(&kind),
        util::esc(&name),
        chips,
        util::esc(&i18n::t(&format!("srp_d_{}", kind))),
        cfg,
        foot
    )
}

pub fn render_search_page(host: &El) {
    let mut list: Vec<Value> = settings::s().search_providers;
    if list.is_empty() {
        list = settings::Settings::default().search_providers;
    }
    let kinds: Vec<String> = SRP_KINDS.iter().map(|k| k.to_string()).collect();
    list = list
        .into_iter()
        .filter(|p| kinds.contains(&util::vstr(p, "kind")))
        .map(|p| {
            let kind = util::vstr(&p, "kind");
            let name = {
                let n = util::vstr(&p, "name");
                if n.is_empty() { srp_name(&kind) } else { n }
            };
            json!({ "kind": kind, "name": name, "enabled": util::truthy(&p.get("enabled").cloned().unwrap_or(json!(true))) })
        })
        .collect();
    settings::set_s(|s| s.search_providers = list.clone());

    let def = srp_default_kind();
    let enabled_n = list.iter().filter(|p| util::truthy(&p["enabled"])).count();
    let first_enabled = list.iter().position(|p| util::truthy(&p["enabled"]));
    let missing: Vec<&str> = SRP_KINDS
        .iter()
        .copied()
        .filter(|k| !list.iter().any(|p| util::vstr(p, "kind") == *k))
        .collect();

    let cards: String = list
        .iter()
        .enumerate()
        .map(|(idx, p)| srp_card(p, idx, list.len(), &def, first_enabled))
        .collect();

    let picker = if srp_pick() {
        let inner = if missing.is_empty() {
            format!("<span class=\"srp-kh\">{}</span>", util::esc(&i18n::t("srp_all_added")))
        } else {
            missing
                .iter()
                .map(|k| {
                    format!(
                        "<button class=\"srp-pickbtn\" data-srp-addkind=\"{}\">{}</button>",
                        util::esc(k),
                        srp_ico(k)
                    )
                })
                .collect::<String>()
        };
        format!(
            "<div class=\"srp-pick\"><b>{}</b>{inner}<button class=\"btn ghost\" data-srp-pick-cancel=\"1\">{}</button></div>",
            util::esc(&i18n::t("srp_pick_title")),
            util::esc(&i18n::t("srp_cancel"))
        )
    } else {
        String::new()
    };

    let head = sp_head(
        &i18n::t("srp_title"),
        &i18n::t("srp_desc"),
        &format!(
            "<button class=\"mp-add\" data-srp-add=\"1\"{}>{}<span>{}</span></button>",
            if missing.is_empty() { " disabled" } else { "" },
            icons::ic("plus"),
            util::esc(&i18n::t("srp_add"))
        ),
    );

    let banner = format!(
        "<div class=\"mcp-ban\">{}<div><b>{}</b><span>{}</span></div></div>",
        icons::ic("wand"),
        util::esc(&i18n::t("srp_banner_t")),
        util::esc(&i18n::t("srp_banner_d"))
    );

    let avail = i18n::tf(
        "srp_avail",
        &[("n", &enabled_n.to_string()), ("total", &list.len().to_string())],
    );

    dom::html(
        host,
        &format!(
            "<div class=\"srppg\" style=\"{}\">{head}{banner}{picker}\
            <div class=\"srp-list\">{cards}</div>\
            <div class=\"srp-common\"><b>{}</b><span>{}</span></div></div>",
            SP_PAD,
            util::esc(&i18n::t("srp_common")),
            util::esc(&avail)
        ),
    );

    let host_c = host.clone();
    dom::on_click(host, move |ev| {
        if dom::qs_in(&host_c, ".srppg").is_none() {
            return;
        }
        let tgt = dom::target_el(&ev);
        let g = |k: &str| tgt.as_ref().and_then(|e| dom::closest(e, k));

        let ib = g(".srp-ib, .srp-defbtn, .mp-add");
        if let Some(b) = &ib {
            if dom::disabled(b) {
                return;
            }
        }

        if g("[data-srp-add]").is_some() {
            set_srp_pick(!srp_pick());
            render_search_page(&host_c);
            return;
        }
        if g("[data-srp-pick-cancel]").is_some() {
            set_srp_pick(false);
            render_search_page(&host_c);
            return;
        }
        if let Some(ak) = g("[data-srp-addkind]") {
            let kind = dom::data(&ak, "srp-addkind");
            let mut cur = settings::s().search_providers;
            let known = SRP_KINDS.contains(&kind.as_str());
            let present = cur.iter().any(|p| util::vstr(p, "kind") == kind);
            if known && !present {
                cur.push(json!({ "kind": kind, "name": srp_name(&kind), "enabled": true }));
                settings::set_s(|s| s.search_providers = cur);
                set_srp_pick(false);
                settings::apply(true);
                render_search_page(&host_c);
            }
            return;
        }
        if let Some(up) = g("[data-srp-up]") {
            let i: usize = dom::data(&up, "srp-up").parse().unwrap_or(0);
            let mut cur = settings::s().search_providers;
            if i > 0 {
                cur.swap(i - 1, i);
                settings::set_s(|s| s.search_providers = cur);
                settings::apply(true);
                render_search_page(&host_c);
            }
            return;
        }
        if let Some(dn) = g("[data-srp-down]") {
            let i: usize = dom::data(&dn, "srp-down").parse().unwrap_or(0);
            let mut cur = settings::s().search_providers;
            if i < cur.len() - 1 {
                cur.swap(i + 1, i);
                settings::set_s(|s| s.search_providers = cur);
                settings::apply(true);
                render_search_page(&host_c);
            }
            return;
        }
        if let Some(tg) = g("[data-srp-tg]") {
            let i: usize = dom::data(&tg, "srp-tg").parse().unwrap_or(0);
            let mut cur = settings::s().search_providers;
            let Some(p) = cur.get(i) else { return };
            let enabled = util::truthy(&p.get("enabled").cloned().unwrap_or(json!(true)));
            let kind = util::vstr(p, "kind");
            let enabled_count = cur.iter().filter(|x| util::truthy(&x["enabled"])).count();
            if enabled && enabled_count <= 1 {
                ui_kit::toast(&i18n::t("srp_only_one"));
                return;
            }
            cur[i]["enabled"] = json!(!enabled);
            settings::set_s(|s| s.search_providers = cur.clone());
            if !enabled && srp_default_kind() == kind {
                settings::set_s(|s| s.spref = "auto".into());
            }
            settings::apply(true);
            render_search_page(&host_c);
            return;
        }
        if let Some(dl) = g("[data-srp-del]") {
            let i: usize = dom::data(&dl, "srp-del").parse().unwrap_or(0);
            let mut cur = settings::s().search_providers;
            if cur.len() <= 1 {
                return;
            }
            let Some(kind) = cur.get(i).map(|p| util::vstr(p, "kind")) else { return };
            let rest_enabled = cur.iter().enumerate().filter(|(j, x)| *j != i && util::truthy(&x["enabled"])).count();
            if rest_enabled == 0 {
                ui_kit::toast(&i18n::t("srp_only_one"));
                return;
            }
            cur.remove(i);
            settings::set_s(|s| s.search_providers = cur);
            if srp_default_kind() == kind {
                settings::set_s(|s| s.spref = "auto".into());
            }
            set_srp_pick(false);
            settings::apply(true);
            render_search_page(&host_c);
            return;
        }
        if let Some(df) = g("[data-srp-def]") {
            let kind = dom::data(&df, "srp-def");
            settings::set_s(|s| {
                s.spref = if kind == "engines" { "multi".into() } else { kind }
            });
            settings::apply(true);
            render_search_page(&host_c);
            return;
        }
        if let Some(cl) = g("[data-srp-clear]") {
            let f = dom::data(&cl, "srp-clear");
            if f == "searchKey" || f == "anysearchKey" {
                settings::set_s(|s| {
                    if f == "searchKey" { s.search_key.clear() } else { s.anysearch_key.clear() }
                });
                settings::apply(true);
                render_search_page(&host_c);
            }
        }
    });

    let host_i = host.clone();
    dom::on_event(host, "input", move |ev| {
        let Some(t) = dom::target_el(&ev) else { return };
        let f = dom::data(&t, "srp-key");
        if f.is_empty() {
            return;
        }
        let val = dom::val(&t);
        settings::set_s(|s| {
            if f == "searchKey" { s.search_key = val.clone() } else { s.anysearch_key = val.clone() }
        });
        settings::apply(true);
        let _ = &host_i;
    });
}

// --------------------------------------------------------------------------
// Voice settings page (legacy `renderVoicePage`)
// --------------------------------------------------------------------------

fn voice_patch() -> Value {
    let v = settings::s().voice.clone();
    json!({
        "engine": v.engine,
        "language": v.language,
        "preset": v.preset,
        "base_url": v.base_url,
        "model": v.model,
        "key": v.key,
        "auto_send": false,
    })
}

async fn persist_voice() {
    if let Err(e) = api::patch("/config", json!({ "voice": voice_patch() })).await {
        ui_kit::toast(&e);
    }
}

async fn voice_install(host: &El) {
    if let Err(e) = api::post("/voice/install", json!({})).await {
        ui_kit::toast(&e);
        return;
    }
    clear_v_poll();
    let host_c = host.clone();
    let id = dom::set_interval(1000, move || {
        let h = host_c.clone();
        api::spawn(async move {
            let st = match crate::voice::v_status(true).await {
                Ok(d) => d,
                Err(_) => return,
            };
            let local = util::vget(&st, "local");
            let inst = util::vget(&local, "install");
            render_voice_page(&h).await;
            if util::vbool(&local, "ready", false) {
                clear_v_poll();
                ui_kit::toast(if settings::s().lang == "zh" { "本地语音引擎已就绪" } else { "Local engine ready" });
                render_voice_page(&h).await;
            } else if !util::vstr(&inst, "error").is_empty() {
                clear_v_poll();
            }
        });
    });
    set_v_poll(Some(id));
}

pub async fn render_voice_page(host: &El) {
    clear_v_poll();
    let st = match crate::voice::v_status(true).await {
        Ok(d) => d,
        Err(_) => Value::Null,
    };
    settings::set_s(|s| s.voice.auto_send = false);

    let z = settings::s().lang == "zh";
    let eng = {
        let e = settings::s().voice.engine.clone();
        if e.is_empty() { "local".into() } else { e }
    };
    let local = util::vget(&st, "local");
    let inst = util::vget(&local, "install");
    let ds = util::vget(&st, "deepseek");
    let presets = util::varr(&st, "presets");
    let cur_preset = presets.iter().find(|p| util::vstr(p, "id") == settings::s().voice.preset).cloned();
    let mb = |b: &Value| -> String {
        (num(b) / 1048576.0).round().to_string()
    };

    let eng_list = [
        ("local", if z { "本地离线" } else { "Local (offline)" },
            if z { "sherpa-onnx + SenseVoice Small · 免费 / 离线 / 1–2 秒出稿" } else { "sherpa-onnx + SenseVoice Small · free, offline, 1–2s" }),
        ("deepseek", "DeepSeek ASR",
            if z { "0.78 元/小时（限时 5 折 0.39 元/小时）· ≤120 秒" } else { "¥0.78/h (50% off ¥0.39/h) · ≤120s" }),
        ("cloud", if z { "OpenAI 兼容云端" } else { "OpenAI-compatible cloud" },
            if z { "OpenAI / Groq / 硅基流动 / 智谱 / Mistral / 自定义" } else { "OpenAI / Groq / SiliconFlow / Zhipu / Mistral / custom" }),
    ];
    let eng_html = format!(
        "<div class=\"veng\">{}</div>",
        eng_list
            .iter()
            .map(|(id, t, d)| format!(
                "<div class=\"vcard{}\" data-engine=\"{}\" data-v-engine=\"{}\">\
                <div class=\"vct\">{}</div><div class=\"vcd\">{}</div></div>",
                if eng == *id { " on" } else { "" },
                id,
                id,
                util::esc(t),
                util::esc(d)
            ))
            .collect::<String>()
    );

    let mut local_html = String::new();
    if eng == "local" {
        let status: String;
        if util::vbool(&local, "ready", false) {
            let dir = util::vstr(&local, "dir");
            status = format!(
                "<span class=\"vchip ok\">✓ {}</span>{}",
                if z { "已就绪" } else { "Ready" },
                if dir.is_empty() { String::new() } else { format!("<div class=\"vnote\"><code>{}</code></div>", util::esc(&dir)) }
            );
        } else if util::truthy(&inst.get("active").cloned().unwrap_or(json!(false))) {
            let percent = util::vnum(&inst, "percent", 0.0).min(100.0);
            let stage = util::vstr(&inst, "stage");
            let file = util::vstr(&inst, "file");
            let file_note = if file.is_empty() { String::new() } else { format!(" · {}", util::esc(&file)) };
            status = format!(
                "<div class=\"vprog\"><div class=\"vprog-i\" style=\"width:{}%\"></div></div>\
                <div class=\"vnote\">{}{}</div>\
                <div class=\"vnote\">{} {}/{} MB ({}%)</div>",
                percent,
                util::esc(&stage),
                file_note,
                if z { "已下载" } else { "Downloaded" },
                mb(&inst["downloaded"]),
                mb(&inst["total"]),
                percent
            );
        } else if !util::vstr(&inst, "error").is_empty() {
            status = format!(
                "<span class=\"vchip err\">✕ {}</span>\
                <button class=\"btn\" id=\"voice-install-btn\" data-v-install=\"retry\">{}</button>",
                util::esc(&util::vstr(&inst, "error")),
                if z { "重试" } else { "Retry" }
            );
        } else {
            status = format!(
                "<button class=\"btn\" id=\"voice-install-btn\" data-v-install=\"1\">{}<span>{}</span></button>",
                icons::ic("dl"),
                if z { "下载并安装（约 254 MB）" } else { "Download & install (~254 MB)" }
            );
        }
        let engine_name = util::vstr(&local, "engine_name");
        let model_name = util::vstr(&local, "model_name");
        let model_bytes = util::vnum(&local, "model_bytes", 0.0);
        let model_note = if model_name.is_empty() {
            "SenseVoice Small（int8）".into()
        } else {
            model_name
        };
        let bytes_note = if model_bytes > 0.0 {
            format!(" · {} MB", mb(&local["model_bytes"]))
        } else {
            String::new()
        };
        local_html = format!(
            "<div class=\"vcard on\" style=\"cursor:default\"><div class=\"vct\">{}</div>\
            <div class=\"vnote\">{}{}</div>{}\
            <div class=\"vnote\">{}</div></div>",
            util::esc(if engine_name.is_empty() { "sherpa-onnx + SenseVoice Small" } else { &engine_name }),
            util::esc(&model_note),
            bytes_note,
            status,
            util::esc(if z {
                "首次安装会下载 sherpa-onnx v2.0.4 引擎包（约 27 MB）与 SenseVoice Small int8 模型（约 228 MB），来源 GitHub / gh-proxy 与 hf-mirror；安装后完全离线可用。"
            } else {
                "First install downloads sherpa-onnx v2.0.4 (~27 MB) and SenseVoice Small int8 (~228 MB) from GitHub / gh-proxy and hf-mirror; fully offline after that."
            })
        );
    }

    let langs = [
        ("auto", if z { "自动" } else { "Auto" }),
        ("zh", "中文"), ("en", "English"), ("yue", "粤语"),
        ("ja", "日本語"), ("ko", "한국어"),
    ];
    let cur_lang = settings::s().voice.language.clone();
    let lang_html = format!(
        "<div class=\"vsec\">{}</div><div class=\"vsegrow\">{}</div>",
        if z { "识别语言" } else { "Language" },
        langs.iter().map(|(k, n)| format!(
            "<button class=\"vseg{}\" data-v-lang=\"{}\">{}</button>",
            if cur_lang == *k { " on" } else { "" },
            k,
            util::esc(n)
        )).collect::<String>()
    );

    let mut ds_html = String::new();
    if eng == "deepseek" {
        let url = {
            let u = util::vstr(&ds, "url");
            if u.is_empty() { "https://api.deepseek.com/v1/tools/asr".into() } else { u }
        };
        let key_row: String;
        let cur_key = settings::s().voice.key.clone();
        if util::vbool(&ds, "has_own_key", false) {
            key_row = format!(
                "<input class=\"vin\" type=\"password\" data-v-key placeholder=\"{}\" value=\"{}\" autocomplete=\"off\" spellcheck=\"false\">",
                util::esc(if z { "已保存（输入以覆盖）" } else { "Saved (type to replace)" }),
                util::esc(&cur_key)
            );
        } else if util::vbool(&ds, "has_key", false) {
            key_row = format!(
                "<div class=\"vnote\">✓ {}</div>",
                util::esc(if z { "已复用「供应商」里 DeepSeek 的 API Key，无需再填" } else { "Reusing the DeepSeek API Key from Providers — no entry needed" })
            );
        } else {
            key_row = format!(
                "<input class=\"vin\" type=\"password\" data-v-key placeholder=\"{}\" value=\"{}\" autocomplete=\"off\" spellcheck=\"false\">\
                <div class=\"vnote\">{} <a class=\"vlink\" href=\"https://platform.deepseek.com/api_keys\" target=\"_blank\" rel=\"noopener\">platform.deepseek.com/api_keys ↗</a></div>",
                util::esc(if z { "DeepSeek API Key" } else { "DeepSeek API key" }),
                util::esc(&cur_key),
                util::esc(if z { "在 platform.deepseek.com 创建 API Key：" } else { "Create an API key at platform.deepseek.com:" })
            );
        }
        ds_html = format!(
            "<div class=\"vcard on\" style=\"cursor:default\"><div class=\"vct\">DeepSeek ASR</div>\
            <div class=\"vnote\"><code>{}</code></div>\
            <div class=\"vnote\">{}</div>\
            <div class=\"vrow\">{}</div></div>",
            util::esc(&url),
            util::esc(if z { "≤120 秒 / ≤8 MiB · 自动识别 21 语种 · 0.78 元/小时（限时 5 折 0.39 元/小时）" } else { "≤120s / ≤8 MiB · auto-detects 21 languages · ¥0.78/h (50% off ¥0.39/h)" }),
            key_row
        );
    }

    let mut cloud_html = String::new();
    if eng == "cloud" {
        let cur_preset_id = settings::s().voice.preset.clone();
        let preset_chips = presets.iter().map(|p| format!(
            "<button class=\"vseg{}\" data-v-preset=\"{}\">{}</button>",
            if cur_preset_id == util::vstr(p, "id") { " on" } else { "" },
            util::esc(&util::vstr(p, "id")),
            util::esc(&util::vstr(p, "name"))
        )).collect::<String>();
        let base_ph = cur_preset.as_ref().map(|p| util::vstr(p, "base_url")).unwrap_or_default();
        let model_ph = cur_preset.as_ref().map(|p| util::vstr(p, "model")).unwrap_or_default();
        let note = util::vstr(&st, "preset_note");
        let custom_warn = cur_preset_id == "custom" && settings::s().voice.base_url.is_empty();
        let key_row: String;
        if util::vbool(&st, "has_key", false) {
            key_row = format!("<div class=\"vnote\">✓ {}</div>", util::esc(if z { "API Key 已保存" } else { "API key saved" }));
        } else {
            key_row = format!(
                "<input class=\"vin\" type=\"password\" data-v-key placeholder=\"{}\" value=\"{}\" autocomplete=\"off\" spellcheck=\"false\">",
                util::esc(if z { "API Key" } else { "API key" }),
                util::esc(&settings::s().voice.key)
            );
        }
        let key_url = cur_preset.as_ref().map(|p| util::vstr(p, "key_url")).unwrap_or_default();
        let key_url_html = if key_url.is_empty() {
            String::new()
        } else {
            format!(
                " <a class=\"vlink\" href=\"{}\" target=\"_blank\" rel=\"noopener\">{}</a>",
                util::esc(&key_url),
                if z { "获取 Key ↗" } else { "Get key ↗" }
            )
        };
        cloud_html = format!(
            "<div class=\"vcard on\" style=\"cursor:default\"><div class=\"vct\">{}</div>\
            <div class=\"vsegrow\">{}</div>\
            {}\
            <div class=\"vrow\"><input class=\"vin\" data-v-baseurl placeholder=\"{}\" value=\"{}\" autocomplete=\"off\" spellcheck=\"false\">\
            <input class=\"vin\" data-v-model placeholder=\"{}\" value=\"{}\" autocomplete=\"off\" spellcheck=\"false\"></div>\
            {}\
            <div class=\"vrow\">{}{}</div></div>",
            util::esc(if z { "OpenAI 兼容云端" } else { "OpenAI-compatible cloud" }),
            preset_chips,
            if note.is_empty() { String::new() } else { format!("<div class=\"vnote\">{}</div>", util::esc(&note)) },
            util::esc(if base_ph.is_empty() { if z { "Base URL（以 /v1 结尾）" } else { "Base URL (ending /v1)" } } else { &base_ph }),
            util::esc(&settings::s().voice.base_url),
            util::esc(if model_ph.is_empty() { if z { "模型名称" } else { "Model" } } else { &model_ph }),
            util::esc(&settings::s().voice.model),
            if custom_warn {
                format!("<div class=\"vnote err\">{}</div>", util::esc(if z {
                    "请填写 Base URL（以 /v1 结尾，后端会自动拼 /audio/transcriptions）"
                } else {
                    "Please fill the Base URL (ending /v1; the backend appends /audio/transcriptions)"
                }))
            } else { String::new() },
            key_row,
            key_url_html
        );
    }

    let auto_html = format!(
        "<div class=\"vcard\" style=\"cursor:default\">\
        <div class=\"vct\">{}</div>\
        <div class=\"vnote\">{}</div></div>",
        if z { "识别后仅填入输入框" } else { "Insert into input only" },
        util::esc(if z {
            "语音结束后只会把识别出的文字回填到输入框，不会自动发送；确认后再手动点发送按钮。"
        } else {
            "Recognized text is inserted into the input box only — it is never sent automatically; press the send button yourself."
        })
    );

    let foot_html = format!(
        "<div class=\"vfoot\"><button class=\"btn\" id=\"voice-save-btn\" data-v-save=\"1\">{}</button>\
        <button class=\"btn\" data-v-reset=\"1\">{}</button></div>",
        if z { "保存设置" } else { "Save" },
        if z { "恢复默认" } else { "Reset to defaults" }
    );

    let head = sp_head(
        &i18n::t("s_v"),
        if z { "选择语音识别引擎、语言与云端接入参数。" } else { "Pick a speech engine, language and cloud connection." },
        "",
    );

    dom::html(
        host,
        &format!(
            "<div class=\"srppg\" style=\"{}\"><div class=\"vwrap\">{head}{eng_html}{local_html}{lang_html}{ds_html}{cloud_html}{auto_html}{foot_html}</div></div>",
            SP_PAD
        ),
    );

    let host_c = host.clone();
    dom::on_click(host, move |ev| {
        if dom::qs_in(&host_c, ".srppg").is_none() {
            return;
        }
        let tgt = dom::target_el(&ev);
        let g = |k: &str| tgt.as_ref().and_then(|e| dom::closest(e, k));

        if let Some(en) = g("[data-v-engine]") {
            let v = dom::data(&en, "v-engine");
            settings::set_s(|s| s.voice.engine = v);
            let h = host_c.clone();
            api::spawn(async move { persist_voice().await; render_voice_page(&h).await; });
            return;
        }
        if let Some(lg) = g("[data-v-lang]") {
            let v = dom::data(&lg, "v-lang");
            settings::set_s(|s| s.voice.language = v);
            let h = host_c.clone();
            api::spawn(async move { persist_voice().await; render_voice_page(&h).await; });
            return;
        }
        if let Some(pr) = g("[data-v-preset]") {
            let id = dom::data(&pr, "v-preset");
            let p = presets.iter().find(|x| util::vstr(x, "id") == id).cloned();
            let old = presets.iter().find(|x| util::vstr(x, "id") == settings::s().voice.preset).cloned();
            settings::set_s(|s| s.voice.preset = id.clone());
            if let Some(p) = p {
                let old_b = old.as_ref();
                let need_fill = |cur: &str| cur.is_empty()
                    || old_b.map(|o| cur == util::vstr(o, "base_url") || cur == util::vstr(o, "model")).unwrap_or(false);
                settings::set_s(|s| {
                    if need_fill(&s.voice.base_url) { s.voice.base_url = util::vstr(&p, "base_url") }
                    if need_fill(&s.voice.model) { s.voice.model = util::vstr(&p, "model") }
                });
            }
            let h = host_c.clone();
            api::spawn(async move { persist_voice().await; render_voice_page(&h).await; });
            return;
        }
        if g("[data-v-install]").is_some() {
            let h = host_c.clone();
            api::spawn(async move { voice_install(&h).await; });
            return;
        }
        if g("[data-v-save]").is_some() {
            let h = host_c.clone();
            api::spawn(async move {
                persist_voice().await;
                ui_kit::toast(if settings::s().lang == "zh" { "已保存" } else { "Saved" });
                let _ = crate::voice::v_status(true).await;
                render_voice_page(&h).await;
            });
            return;
        }
        if g("[data-v-reset]").is_some() {
            settings::set_s(|s| s.voice = settings::VoiceSettings::default());
            let h = host_c.clone();
            api::spawn(async move {
                persist_voice().await;
                ui_kit::toast(if settings::s().lang == "zh" { "已恢复默认" } else { "Defaults restored" });
                let _ = crate::voice::v_status(true).await;
                render_voice_page(&h).await;
            });
        }
    });

    let host_i = host.clone();
    dom::on_event(host, "input", move |ev| {
        let Some(t) = dom::target_el(&ev) else { return };
        let key = dom::data(&t, "v-key");
        let base = dom::data(&t, "v-baseurl");
        let model = dom::data(&t, "v-model");
        let val = dom::val(&t);
        if !key.is_empty() {
            settings::set_s(|s| s.voice.key = val);
        } else if !base.is_empty() {
            settings::set_s(|s| s.voice.base_url = val);
        } else if !model.is_empty() {
            settings::set_s(|s| s.voice.model = val);
        }
        let _ = &host_i;
    });
}

// --------------------------------------------------------------------------
// Settings panel dispatcher + generic row renderer (legacy `panel`)
// --------------------------------------------------------------------------

pub fn panel() {
    if let Some(p) = pvs() {
        p.stop.set(true);
    }
    clear_v_poll();

    let Some(p) = dom::by_id("sp") else { return };
    dom::html(&p, "");

    let t = crate::settings_core::tab();
    if let Some(c) = dom::by_id("card") {
        dom::cls(&c, "wide", t == "m" || t == "u" || t == "mcp");
    }

    match t.as_str() {
        "m" => { crate::models_page::render_model_page(&p); return; }
        "mem" => { crate::memory_skills::render_memory_page(&p); return; }
        "u" => { crate::usage_page::render_usage_page(&p); return; }
        "arch" => { crate::prompt_archive::render_archive_page(&p); return; }
        "mcp" => { crate::mcp::render_mcp_page(&p); return; }
        "ws" => { crate::workspace::render_workspace_page(&p); return; }
        "phone" => {
            // render_phone_page 是 async 函数（先写骨架再拉 /pairing）；必须 spawn 才会真正执行。
            let p2 = p.clone();
            crate::api::spawn(async move { crate::workspace::render_phone_page(&p2).await; });
            return;
        }
        "sp" => {
            if let Some(c) = dom::by_id("card") { dom::add_cls(&c, "wide"); }
            crate::prompt_archive::render_prompt_page(&p);
            return;
        }
        "inj" => { crate::prompt_archive::render_inj_page(&p); return; }
        "s" => {
            if let Some(c) = dom::by_id("card") { dom::add_cls(&c, "wide"); }
            render_search_page(&p);
            return;
        }
        "v" => {
            if let Some(c) = dom::by_id("card") { dom::add_cls(&c, "wide"); }
            let pc = p.clone();
            api::spawn(async move { render_voice_page(&pc).await; });
            return;
        }
        _ => {}
    }

    let z = settings::s().lang == "zh";
    let (title, desc): (String, String) = match t.as_str() {
        "g" => (i18n::t("s_g"), if z { "你的名字、语言、偏好与系统提示词。".to_string() } else { "Your name, language, preferences and system prompt.".to_string() }),
        "s" => (i18n::t("s_s"), if z { "选择搜索来源并配置搜索密钥。".to_string() } else { "Pick a search source and configure its key.".to_string() }),
        "a" => (i18n::t("s_a"), if z { "主题、字体、配色与布局。".to_string() } else { "Theme, font, colors and layout.".to_string() }),
        "bg" => (i18n::t("s_bg"), if z { "启用底图，选择一张背景图片或纯色背景。".to_string() } else { "Enable a wallpaper and pick an image or solid color.".to_string() }),
        "n" => (i18n::t("s_n"), if z { "所有动画、流式效果与视觉特效设置。".to_string() } else { "All animation, streaming and visual-effect settings.".to_string() }),
        "p" => (i18n::t("s_p"), if z { "控制 Parable 能对你的文件做什么，以及思考强度。".to_string() } else { "Control what Parable may do to your files, and thinking effort.".to_string() }),
        "sp" => (i18n::t("s_sp"), if z { "写系统提示词，插入日期、模型、工作区等变量，发送前自动替换。".to_string() } else { "Write the system prompt and insert variables like date, model and workspace — replaced before sending.".to_string() }),
        "inj" => (i18n::t("s_inj"), if z { "可开关的提示词片段，按优先级插入到系统提示词或对话的指定位置。".to_string() } else { "Toggleable prompt fragments inserted at a chosen position, ordered by priority.".to_string() }),
        "net" => (i18n::t("s_net"), if z { "HTTP 代理与网络选项。".to_string() } else { "HTTP proxy and network options.".to_string() }),
        "d" => (i18n::t("s_d"), if z { "会话保留与数据清理。".to_string() } else { "Session retention and data cleanup.".to_string() }),
        "arch" => (i18n::t("s_arch"), if z { "已归档的对话不会出现在侧栏。可以在这里搜索、打开或取消归档。".to_string() } else { "Archived chats are hidden from the sidebar. Search, open or restore them here.".to_string() }),
        _ => (i18n::t("set"), String::new()),
    };

    let desc_html = if desc.is_empty() {
        String::new()
    } else {
        format!("<p>{}</p>", util::esc(&desc))
    };
    dom::html(&p, &format!("<div class=\"sphd\"><h2>{}</h2>{}</div><div class=\"setbody\"></div>", util::esc(&title), desc_html));

    let Some(body) = dom::qs_in(&p, ".setbody") else { return };
    let mut i = 0u32;
    for c in sc(&t) {
        if !row_visible(&c) {
            continue;
        }
        if c.t == "hd" {
            let hd = dom::create("div");
            dom::add_cls(&hd, "setsec");
            dom::text(&hd, &i18n::t(&c.l));
            dom::append(&body, &hd);
            continue;
        }
        let r = dom::create("div");
        let sticky = ["ta", "th", "pv", "rl", "rules"].contains(&c.t.as_str());
        dom::add_cls(&r, &format!("sr{}", if sticky { " stk" } else { "" }));
        dom::style(&r, "--i", &i.to_string());
        i += 1;
        let label = if c.l.is_empty() { String::new() } else { util::esc(&i18n::t(&c.l)) };
        let hint = if c.h.is_empty() { String::new() } else { format!("<small>{}</small>", util::esc(&i18n::t(&c.h))) };
        dom::html(&r, &format!("<div>{}{}</div><div class=\"ct\"></div>", label, hint));
        let Some(ct) = dom::qs_in(&r, ".ct") else { continue };
        paint_ct(&ct, &c);
        dom::append(&body, &r);
    }
    crate::settings_core::mark_hits();
}

/// Paint one settings row's content column (legacy inner `f()` closure).
fn paint_ct(ct: &El, c: &Row) {
    match c.t.as_str() {
        "seg" => {
            set_class(ct, "ct seg");
            let opts: Vec<Value> = if c.k == "lvl" {
                crate::settings_core::level_options().into_iter().map(|v| json!(v)).collect()
            } else {
                c.o.clone()
            };
            let v = s_get(&c.k);
            let html = opts
                .iter()
                .map(|o| {
                    let a = if c.i { o.clone() } else { o.get(0).cloned().unwrap_or(json!(null)) };
                    let n = if c.k == "lvl" {
                        crate::settings_core::lvl_name(a.as_i64().unwrap_or(0) as i32)
                    } else if c.i {
                        i18n::t(&format!("{}{}", c.p, util::to_str(o)))
                    } else {
                        util::to_str(o.get(1).unwrap_or(&a))
                    };
                    // 数值选项（如 lvl: 0/1/2/3 整数）与 settings 中的 f64 值需按数值比较，
                    // 否则 serde_json 的 Number 整数/浮点不相等，选中态永远不显示。
                    let same = match (a.as_f64(), v.as_f64()) {
                        (Some(x), Some(y)) => (x - y).abs() < 1e-9,
                        _ => a == v,
                    };
                    let on = if same { "on" } else { "" };
                    format!("<button data-v=\"{}\" class=\"{}\">{}</button>", util::esc(&util::to_str(&a)), on, util::esc(&n))
                })
                .collect::<String>();
            dom::html(ct, &html);
            let c2 = c.clone();
            let ct_c = ct.clone();
            dom::on_click(ct, move |ev| {
                let Some(b) = dom::target_el(&ev).and_then(|e| dom::closest(&e, "button")) else { return };
                let val = dom::data(&b, "v");
                let v2 = if c2.k == "lvl" || c2.num {
                    json!(val.parse::<f64>().unwrap_or(0.0))
                } else {
                    json!(val)
                };
                s_set(&c2.k, v2);
                settings::apply(true);
                if c2.k == "lang" {
                    crate::settings_core::nav();
                    panel();
                } else if c2.k == "charAnim" {
                    panel();
                } else {
                    paint_ct(&ct_c, &c2);
                }
            });
        }
        "rl" => {
            set_class(ct, "ct rl");
            let v = s_get(&c.k);
            let html = c.o
                .iter()
                .map(|a| {
                    let s = util::to_str(a);
                    let on = if *a == v { " on" } else { "" };
                    format!(
                        "<button class=\"ro{}\" data-v=\"{}\"><span>{}<small>{}</small></span></button>",
                        on,
                        util::esc(&s),
                        i18n::t(&format!("p_{}", s)),
                        i18n::t(&format!("d_{}", s))
                    )
                })
                .collect::<String>();
            dom::html(ct, &html);
            let c2 = c.clone();
            let ct_c = ct.clone();
            dom::on_click(ct, move |ev| {
                let Some(b) = dom::target_el(&ev).and_then(|e| dom::closest(&e, "button")) else { return };
                s_set("perm", json!(dom::data(&b, "v")));
                settings::apply(true);
                paint_ct(&ct_c, &c2);
            });
        }
        "th" => {
            set_class(ct, "ct tcs");
            let v = s_get(&c.k);
            let palette = [
                ("light", "#faf9f5,#f5f4ed"),
                ("auto", "#faf9f5 42%,#262624 58%"),
                ("dark", "#262624,#1f1e1d"),
            ];
            let html = palette
                .iter()
                .map(|(a, g)| format!(
                    "<button class=\"tc{}\" data-v=\"{}\"><i style=\"background:linear-gradient(160deg,{})\"></i><span>{}</span></button>",
                    if json!(*a) == v { " on" } else { "" },
                    a,
                    g,
                    i18n::t(a)
                ))
                .collect::<String>();
            dom::html(ct, &html);
            let c2 = c.clone();
            let ct_c = ct.clone();
            dom::on_click(ct, move |ev| {
                let Some(b) = dom::target_el(&ev).and_then(|e| dom::closest(&e, "button")) else { return };
                s_set(&c2.k, json!(dom::data(&b, "v")));
                settings::apply(true);
                paint_ct(&ct_c, &c2);
            });
        }
        "sw" => {
            set_class(ct, "ct sws");
            let v = s_get(&c.k);
            let html = sw()
                .iter()
                .map(|a| format!(
                    "<button data-v=\"{}\" style=\"background:{}\" class=\"{}\"></button>",
                    a,
                    a,
                    if json!(*a) == v { "on" } else { "" }
                ))
                .collect::<String>();
            dom::html(ct, &html);
            let c2 = c.clone();
            let ct_c = ct.clone();
            dom::on_click(ct, move |ev| {
                let Some(b) = dom::target_el(&ev).and_then(|e| dom::closest(&e, "button")) else { return };
                s_set(&c2.k, json!(dom::data(&b, "v")));
                settings::apply(true);
                paint_ct(&ct_c, &c2);
            });
        }
        "color" => {
            set_class(ct, "ct color");
            let v = util::to_str(&s_get(&c.k));
            let cur = if v.is_empty() { "#1e1e1e".to_string() } else { v.clone() };
            let pick = i18n::t("bgSolidPick");
            dom::html(ct, &format!(
                "<input type=\"color\" class=\"clr\" value=\"{}\" title=\"{}\" aria-label=\"{}\"><span class=\"rv\">{}</span>",
                util::esc(&cur),
                util::esc(&pick),
                util::esc(&pick),
                util::esc(&v)
            ));
            let Some(input) = dom::qs_in(ct, "input") else { return };
            let Some(rv) = dom::qs_in(ct, ".rv") else { return };
            let k = c.k.clone();
            dom::on_input(&input, move |val| {
                s_set(&k, json!(val));
                dom::text(&rv, &val);
                settings::apply(true);
            });
        }
        "rg" => {
            if dom::first_child(ct).is_none() {
                dom::html(ct, &format!(
                    "<input type=\"range\" min=\"{}\" max=\"{}\" step=\"{}\"><span class=\"rv\"></span>",
                    c.min, c.max, c.step
                ));
                let Some(input) = dom::qs_in(ct, "input") else { return };
                let Some(rv) = dom::qs_in(ct, ".rv") else { return };
                let k = c.k.clone();
                let u = c.u.clone();
                dom::on_input(&input, move |val| {
                    let n: f64 = val.parse().unwrap_or(0.0);
                    s_set(&k, json!(n));
                    settings::apply(true);
                    dom::text(&rv, &format!("{}{}", settings::fmt_num(n), u));
                });
            }
            let Some(input) = dom::qs_in(ct, "input") else { return };
            let Some(rv) = dom::qs_in(ct, ".rv") else { return };
            let v = s_get(&c.k).as_f64().unwrap_or(0.0);
            dom::set_val(&input, &settings::fmt_num(v));
            dom::text(&rv, &format!("{}{}", settings::fmt_num(v), c.u));
            let off = match c.k.as_str() {
                "anim" => settings::s().anim_off,
                "glassLevel" => !settings::s().glass,
                "blur" | "bgBlur" => settings::s().blur_off,
                _ => false,
            };
            dom::cls(ct, "dis", off);
            dom::set_disabled(&input, off);
        }
        "bg" => paint_bg(ct),
        "rules" => {
            set_class(ct, "ct");
            dom::html(ct, "<div class=\"rlist\"></div>");
            if let Some(list) = dom::qs_in(ct, ".rlist") {
                crate::settings_core::rules_render(&list);
            }
        }
        "tx" | "ta" => {
            if dom::first_child(ct).is_none() {
                let inner = if c.t == "tx" {
                    "<input class=\"tx\">"
                } else {
                    "<textarea class=\"tx\" rows=\"4\" style=\"height:auto\"></textarea>"
                };
                dom::html(ct, inner);
                let Some(input) = dom::first_child(ct) else { return };
                let k = c.k.clone();
                dom::on_input(&input, move |val| {
                    s_set(&k, json!(val));
                    settings::apply(true);
                });
            }
            let Some(input) = dom::first_child(ct) else { return };
            dom::set_val(&input, &util::to_str(&s_get(&c.k)));
        }
        "tg" => {
            let v = util::truthy(&s_get(&c.k));
            dom::html(ct, &format!("<button class=\"tg{}\"></button>", if v { " on" } else { "" }));
            let Some(btn) = dom::first_child(ct) else { return };
            let c2 = c.clone();
            let ct_c = ct.clone();
            dom::on_click0(&btn, move || {
                let cur = util::truthy(&s_get(&c2.k));
                s_set(&c2.k, json!(!cur));
                if c2.k == "notify" && !cur {
                    request_notify_permission();
                }
                settings::apply(true);
                if c2.k == "animOff" || c2.k == "blurOff" || c2.k == "glass" {
                    panel();
                    return;
                }
                paint_ct(&ct_c, &c2);
            });
        }
        "rs" => {
            set_class(ct, "");
            dom::html(ct, &format!("<button class=\"btn\">{}</button>", i18n::t("reset")));
            let Some(btn) = dom::first_child(ct) else { return };
            dom::on_click0(&btn, || {
                settings::put_s(settings::Settings::default());
                settings::apply(true);
                crate::settings_core::nav();
                panel();
            });
        }
        "pv" => {
            set_class(ct, "");
            dom::html(ct, &format!("<button class=\"btn\">{}</button><div id=\"pv\" style=\"margin-top:12px\"></div>", i18n::t("play")));
            let Some(btn) = dom::first_child(ct) else { return };
            dom::on_click0(&btn, move || {
                if let Some(p) = pvs() { p.stop.set(true); }
                let Some(pv) = dom::by_id("pv") else { return };
                dom::html(&pv, "");
                if settings::s().char_anim == "blur" {
                    let sig = stream::Sig::new();
                    set_pvs(Some(sig));
                    let text = if settings::s().lang == "zh" {
                        "逐字符模糊放大，像墨水在纸上化开。**Each character** settles into focus."
                    } else {
                        "Each character blurs in and **settles into focus**, like ink spreading on paper."
                    };
                    md::md_inline(&pv, text, None, false);
                } else {
                    let text = if settings::s().lang == "zh" {
                        "每个字轻轻浮起，前后交叠不阻塞。**Each character** rises into place."
                    } else {
                        "Each character rises and **settles into place**, overlapping without blocking."
                    };
                    md::render_block(&pv, text, Some(stream::Ink::new()), false);
                }
            });
        }
        "mcp" => paint_mcp(ct),
        "hooks" => paint_hooks(ct),
        "profiles" => paint_profiles(ct),
        "exp" => paint_exp(ct),
        "danger" => paint_danger(ct),
        "about" => paint_about(ct),
        "server" => paint_server(ct),
        "update" => paint_update(ct),
        "sp" => paint_sp_preview(ct),
        _ => {}
    }
}

// --------------------------------------------------------------------------
// Row-type renderers
// --------------------------------------------------------------------------

fn request_notify_permission() {
    let win = dom::win();
    let notify = js_sys::Reflect::get(&win, &wasm_bindgen::JsValue::from_str("Notification")).ok();
    let Some(notify) = notify else { return };
    if notify.is_undefined() { return; }
    let perm = js_sys::Reflect::get(&notify, &wasm_bindgen::JsValue::from_str("permission"))
        .ok()
        .and_then(|p| p.as_string())
        .unwrap_or_default();
    if perm == "default" {
        let _ = js_sys::Reflect::get(&notify, &wasm_bindgen::JsValue::from_str("requestPermission"));
    }
}

fn paint_bg(ct: &El) {
    set_class(ct, "ct");
    dom::html(
        ct,
        "<div class=\"bgpick\">\
        <div class=\"bgprev\" id=\"bg-prev\"></div>\
        <div class=\"bgacts\">\
        <button class=\"btn\" id=\"bg-choose\"></button>\
        <button class=\"btn ghost\" id=\"bg-clear\"></button>\
        </div>\
        </div>\
        <input type=\"file\" id=\"bg-file\" accept=\"image/*\" hidden>\
        <div class=\"bghint\" id=\"bg-hint\"></div>",
    );
    let Some(prev) = dom::qs_in(ct, "#bg-prev") else { return };
    let Some(hint) = dom::qs_in(ct, "#bg-hint") else { return };
    let Some(clear) = dom::qs_in(ct, "#bg-clear") else { return };
    let Some(choose) = dom::qs_in(ct, "#bg-choose") else { return };
    let Some(file_inp) = dom::qs_in(ct, "#bg-file") else { return };

    let paint_prev = {
        let prev = prev.clone();
        let hint = hint.clone();
        let clear = clear.clone();
        let choose = choose.clone();
        move || {
            let has = !settings::s().bg_img.is_empty();
            if has {
                dom::style(&prev, "background-image", &format!("url(\"{}\")", settings::s().bg_img));
                dom::rm_cls(&prev, "empty");
                dom::text(&prev, "");
            } else {
                dom::style_rm(&prev, "background-image");
                dom::add_cls(&prev, "empty");
                dom::text(&prev, &i18n::t("bg_none"));
            }
            dom::set_disabled(&clear, !has);
            dom::text(&choose, &i18n::t(if has { "bg_rechoose" } else { "bg_choose" }));
            let big = settings::s().bg_img.len() > 2_000_000;
            let big_note = if big { i18n::t("bg_big") } else { String::new() };
            dom::text(&hint, &big_note);
        }
    };

    let file_c = file_inp.clone();
    dom::on_click0(&choose, move || {
        let _ = file_c.unchecked_ref::<HtmlInputElement>().click();
    });

    let file_c2 = file_inp.clone();
    let paint_prev_c = paint_prev.clone();
    dom::on_event(&file_inp, "change", move |_| {
        let Some(files) = file_c2.unchecked_ref::<HtmlInputElement>().files() else { return };
        let Some(file) = files.get(0) else { return };
        let _ = file_c2.unchecked_ref::<HtmlInputElement>().set_value("");
        let ftype = file.type_();
        if !ftype.starts_with("image/") {
            ui_kit::toast(&i18n::t("bg_notimage"));
            return;
        }
        let Ok(reader) = web_sys::FileReader::new() else { return };
        let reader_c = reader.clone();
        let paint_prev_c2 = paint_prev_c.clone();
        let onload = wasm_bindgen::closure::Closure::once_into_js(move || {
            let src = js_sys::Reflect::get(&reader_c, &wasm_bindgen::JsValue::from_str("result"))
                .map(|v| v.as_string().unwrap_or_default())
                .unwrap_or_default();
            let Ok(im) = HtmlImageElement::new() else { return };
            let im_c = im.clone();
            let src_img = src.clone();
            let onimg = wasm_bindgen::closure::Closure::once_into_js(move || {
                let max = 2560.0;
                let k = (max / im_c.natural_width().max(im_c.natural_height()) as f64).min(1.0);
                if k >= 1.0 && src_img.len() < 1_500_000 {
                    settings::set_s(|s| { s.bg_img = src_img.clone(); s.bg_on = true; });
                    settings::apply(true);
                    paint_prev_c2();
                    repaint_panel();
                    return;
                }
                let Ok(cv): Result<HtmlCanvasElement, _> = dom::create("canvas").dyn_into() else { return };
                cv.set_width((im_c.natural_width() as f64 * k).round() as u32);
                cv.set_height((im_c.natural_height() as f64 * k).round() as u32);
                let Some(ctx) = cv.get_context("2d").ok().flatten().and_then(|c| c.dyn_into::<CanvasRenderingContext2d>().ok()) else { return };
                let _ = ctx.draw_image_with_html_image_element(&im_c, 0.0, 0.0);
                match cv.to_data_url_with_type("image/jpeg") {
                    Ok(data) => {
                        settings::set_s(|s| { s.bg_img = data; s.bg_on = true; });
                        settings::apply(true);
                        paint_prev_c2();
                        repaint_panel();
                    }
                    Err(_) => ui_kit::toast(&i18n::t("bg_fail")),
                }
            });
            let onerror = wasm_bindgen::closure::Closure::once_into_js(|| ui_kit::toast(&i18n::t("bg_notimage")));
            im.set_onload(Some(onimg.unchecked_ref()));
            im.set_onerror(Some(onerror.unchecked_ref()));
            im.set_src(&src);
        });
        let onerror = wasm_bindgen::closure::Closure::once_into_js(|| ui_kit::toast(&i18n::t("bg_fail")));
        reader.set_onload(Some(onload.unchecked_ref()));
        reader.set_onerror(Some(onerror.unchecked_ref()));
        let _ = reader.read_as_data_url(&file);
    });

    let clear_c = clear.clone();
    let paint_prev_c3 = paint_prev.clone();
    dom::on_click0(&clear, move || {
        settings::set_s(|s| { s.bg_img.clear(); s.bg_on = false; });
        settings::apply(true);
        paint_prev_c3();
        let _ = &clear_c;
    });

    paint_prev();
}

fn repaint_panel() {
    panel();
}

fn paint_mcp(ct: &El) {
    set_class(ct, "");
    dom::html(ct, &format!(
        "<div class=\"mcplist\"></div><button class=\"btn\" data-mcp-add>{}{}</button>",
        icons::ic("plus"),
        i18n::t("mcp_add")
    ));
    let Some(lst) = dom::qs_in(ct, ".mcplist") else { return };

    fn draw(lst: &El) {
        let lst_c = lst.clone();
        api::spawn(async move {
            let Ok(d) = api::get("/mcp").await else { return };
            let servers = util::varr(&d, "servers");
            let status = util::varr(&d, "status");
            let mut st_map: std::collections::HashMap<String, Value> = std::collections::HashMap::new();
            for x in status {
                st_map.insert(util::vstr(&x, "id"), x);
            }
            let html = if servers.is_empty() {
                format!("<div style=\"opacity:.55;font-size:12px;padding:6px 0\">{}</div>", i18n::t("mcp_empty"))
            } else {
                servers.iter().map(|sv| {
                    let st = st_map.get(&util::vstr(sv, "id")).cloned().unwrap_or(Value::Null);
                    let connected = util::vbool(&st, "connected", false);
                    let enabled = util::truthy(&sv["enabled"]);
                    let dot = if enabled { if connected { "ok" } else { "" } } else { "off" };
                    let err = util::vstr(&st, "error");
                    let cmd = util::vstr(sv, "command");
                    let args: Vec<String> = util::varr(sv, "args").iter().map(|a| util::to_str(a)).collect();
                    let tools: Vec<String> = util::varr(&st, "tools").iter().map(|a| util::to_str(a)).collect();
                    let btn = if enabled {
                        if connected { i18n::t("mcp_reconnect") } else { i18n::t("mcp_connect") }
                    } else {
                        i18n::t("mcp_off")
                    };
                    format!(
                        "<div class=\"mcprow\" data-id=\"{}\">\
                        <div style=\"flex:1;min-width:0\"><b>{}</b> <span class=\"mcpdot {}\" title=\"{}\"></span>\
                        <div style=\"opacity:.6;font-size:11px;font-family:var(--mono);word-break:break-all\">{} {}</div>\
                        {}</div>\
                        <button class=\"btn\" data-mcp-c>{}</button>\
                        <button class=\"btn rdel\" data-mcp-del>{}</button></div>",
                        util::esc(&util::vstr(sv, "id")),
                        util::esc(&util::vstr(sv, "name")),
                        dot,
                        util::esc(&err),
                        util::esc(&cmd),
                        args.join(" "),
                        if tools.is_empty() { String::new() } else {
                            format!("<div style=\"opacity:.5;font-size:11px\">{}</div>", util::esc(&tools.join(", ")))
                        },
                        btn,
                        icons::ic("trash")
                    )
                }).collect::<String>()
            };
            dom::html(&lst_c, &html);
        });
    }

    draw(&lst);

    let ct_c = ct.clone();
    let lst_c = lst.clone();
    dom::on_click(ct, move |ev| {
        let row = dom::target_el(&ev).and_then(|e| dom::closest(&e, ".mcprow"));
        let del = dom::target_el(&ev).and_then(|e| dom::closest(&e, "[data-mcp-del]"));
        if let (Some(row), Some(_)) = (&row, del) {
            let id = dom::data(row, "id");
            let lst2 = lst_c.clone();
            api::spawn(async move {
                if let Ok(d) = api::get("/mcp").await {
                    let servers: Vec<Value> = util::varr(&d, "servers").into_iter().filter(|x| util::vstr(x, "id") != id).collect();
                    let _ = api::post("/mcp", json!({ "servers": servers })).await;
                }
                let lst3 = lst2.clone();
                api::spawn(async move { draw(&lst3); });
            });
            return;
        }
        let con = dom::target_el(&ev).and_then(|e| dom::closest(&e, "[data-mcp-c]"));
        if let (Some(row), Some(_)) = (&row, con) {
            let id = dom::data(row, "id");
            let lst2 = lst_c.clone();
            api::spawn(async move {
                match api::post("/mcp/connect", json!({ "id": id })).await {
                    Ok(r) => {
                        let st = util::varr(&r, "status").into_iter().find(|x| util::vstr(x, "id") == id);
                        if let Some(st) = st {
                            if util::vbool(&st, "connected", false) {
                                let n = util::varr(&st, "tools").len();
                                ui_kit::toast(&i18n::tf("mcp_ok", &[("n", &n.to_string())]));
                            } else {
                                let err = util::vstr(&st, "error");
                                ui_kit::toast(&if err.is_empty() { i18n::t("toast") } else { err });
                            }
                        }
                    }
                    Err(e) => ui_kit::toast(&e),
                }
                let lst3 = lst2.clone();
                api::spawn(async move { draw(&lst3); });
            });
            return;
        }
        if dom::target_el(&ev).and_then(|e| dom::closest(&e, "[data-mcp-add]")).is_some() {
            let ct2 = ct_c.clone();
            let lst2 = lst_c.clone();
            ui_kit::prompt_box(&i18n::t("mcp_pname"), None, None, None, move |name: Option<String>| {
                let Some(name) = name else { return };
                let name_i = name.clone();
                let lst_i = lst2.clone();
                let ct_i = ct2.clone();
                ui_kit::prompt_box(&i18n::t("mcp_pcmd"), None, None, None, move |cmd: Option<String>| {
                    let Some(cmd) = cmd else { return };
                    let name_a = name_i.clone();
                    let lst_a = lst_i.clone();
                    let ct_a = ct_i.clone();
                    api::spawn(async move {
                        let parts: Vec<String> = cmd.split_whitespace().map(|s| s.to_string()).collect();
                        let Ok(d) = api::get("/mcp").await else { return };
                        let mut servers = util::varr(&d, "servers");
                        servers.push(json!({
                            "id": format!("mcp_{}", id36(js_sys::Date::now() as u64)),
                            "name": name_a,
                            "command": parts.first().cloned().unwrap_or_default(),
                            "args": parts.into_iter().skip(1).map(|s| json!(s)).collect::<Vec<Value>>(),
                            "env": [],
                            "enabled": true,
                            "timeout_ms": 60000,
                        }));
                        let _ = api::post("/mcp", json!({ "servers": servers })).await;
                        let _ = &ct_a;
                        let lst4 = lst_a.clone();
                        api::spawn(async move { draw(&lst4); });
                    });
                });
            });
        }
    });
}

fn paint_hooks(ct: &El) {
    set_class(ct, "");
    dom::html(ct, &format!(
        "<div class=\"hklist\"></div><button class=\"btn\" data-hk-add>{}{}</button>",
        icons::ic("plus"),
        i18n::t("hk_add")
    ));
    let Some(lst) = dom::qs_in(ct, ".hklist") else { return };
    let events = ["pre_tool_use", "post_tool_use", "stop", "session_start"];

    let draw = {
        let lst = lst.clone();
        move || {
            let hs = settings::s().hooks.clone();
            let html = if hs.is_empty() {
                format!("<div style=\"opacity:.55;font-size:12px;padding:6px 0\">{}</div>", i18n::t("hk_empty"))
            } else {
                hs.iter().enumerate().map(|(i, h)| {
                    let ev = util::vstr(h, "event");
                    let matcher = util::vstr(h, "matcher");
                    let command = util::vstr(h, "command");
                    let opts = events.iter().map(|e| format!(
                        "<option value=\"{}\"{}>{}</option>",
                        e,
                        if ev == *e { " selected" } else { "" },
                        i18n::t(&format!("hk_{}", e))
                    )).collect::<String>();
                    format!(
                        "<div class=\"mcprow\" data-i=\"{}\">\
                        <div style=\"flex:1;min-width:0;display:flex;gap:6px;flex-wrap:wrap\">\
                        <select data-f=\"event\">{}</select>\
                        <input data-f=\"matcher\" value=\"{}\" placeholder=\"matcher\" style=\"width:90px\">\
                        <input data-f=\"command\" value=\"{}\" placeholder=\"{}\" style=\"flex:1;min-width:180px;font-family:var(--mono)\"></div>\
                        <button class=\"btn rdel\" data-hk-del>{}</button></div>",
                        i,
                        opts,
                        util::esc(&if matcher.is_empty() { "*".into() } else { matcher }),
                        util::esc(&command),
                        i18n::t("hk_cmd"),
                        icons::ic("trash")
                    )
                }).collect::<String>()
            };
            dom::html(&lst, &html);
        }
    };
    draw();

    let lst_c = lst.clone();
    dom::on_event(ct, "input", move |ev| {
        let Some(t) = dom::target_el(&ev) else { return };
        let Some(row) = dom::closest(&t, ".mcprow") else { return };
        let f = dom::data(&t, "f");
        if f.is_empty() { return }
        let idx: usize = dom::data(&row, "i").parse().unwrap_or(0);
        let hooks = settings::s().hooks.clone();
        let Some(mut h2) = hooks.get(idx).cloned() else { return };
        let val = dom::val(&t);
        if f == "event" { h2["event"] = json!(val); }
        else if f == "matcher" { h2["matcher"] = json!(val); }
        else { h2["command"] = json!(val); }
        settings::set_s(|s| {
            if let Some(cur) = s.hooks.get_mut(idx) { *cur = h2; }
        });
        settings::apply(true);
        let _ = &lst_c;
    });

    let draw_c = draw.clone();
    dom::on_click(ct, move |ev| {
        let Some(t) = dom::target_el(&ev) else { return };
        if dom::closest(&t, "[data-hk-del]").is_some() {
            let Some(row) = dom::closest(&t, ".mcprow") else { return };
            let idx: usize = dom::data(&row, "i").parse().unwrap_or(0);
            settings::set_s(|s| { s.hooks.remove(idx); });
            settings::apply(true);
            draw_c();
            return;
        }
        if dom::closest(&t, "[data-hk-add]").is_some() {
            settings::set_s(|s| {
                s.hooks.push(json!({ "event": "pre_tool_use", "matcher": "*", "command": "", "timeout_ms": 10000 }));
            });
            settings::apply(true);
            draw_c();
        }
    });
}

fn paint_profiles(ct: &El) {
    set_class(ct, "");
    dom::html(ct, &format!(
        "<div class=\"proflist\"></div><button class=\"btn\" data-prof-save>{}{}</button>",
        icons::ic("plus"),
        i18n::t("prof_save")
    ));
    let Some(lst) = dom::qs_in(ct, ".proflist") else { return };

    let draw = {
        let lst = lst.clone();
        move || {
            let ps = settings::s().profiles.clone();
            let active = settings::s().active_profile.clone();
            let html = if ps.is_empty() {
                format!("<div style=\"opacity:.55;font-size:12px;padding:6px 0\">{}</div>", i18n::t("prof_empty"))
            } else {
                ps.iter().enumerate().map(|(i, pf)| {
                    let model = util::vstr(pf, "model");
                    let perm = util::vstr(pf, "permission_mode");
                    let thinking = pf.get("thinking_level").cloned().unwrap_or(json!(2));
                    let model_txt = if model.is_empty() { i18n::t("prof_nomodel") } else { model };
                    let right = if active == util::vstr(pf, "id") {
                        format!("<span class=\"profon\">{}</span>", i18n::t("prof_on"))
                    } else {
                        format!("<button class=\"btn\" data-prof-apply=\"{}\">{}</button>", i, i18n::t("prof_apply"))
                    };
                    format!(
                        "<div class=\"mcprow\" data-i=\"{}\">\
                        <div style=\"flex:1;min-width:0\"><b>{}</b>\
                        <div style=\"opacity:.6;font-size:11px\">{} · {} · {}</div></div>\
                        {}\
                        <button class=\"btn rdel\" data-prof-del=\"{}\">{}</button></div>",
                        i,
                        util::esc(&util::vstr(pf, "name")),
                        util::esc(&model_txt),
                        i18n::t(&format!("p_{}", perm)),
                        crate::settings_core::lvl_name(thinking.as_f64().unwrap_or(2.0) as i32),
                        right,
                        i,
                        icons::ic("trash")
                    )
                }).collect::<String>()
            };
            dom::html(&lst, &html);
        }
    };
    draw();

    let draw_c = draw.clone();
    let lst_c = lst.clone();
    dom::on_click(ct, move |ev| {
        let Some(t) = dom::target_el(&ev) else { return };
        if let Some(ab) = dom::closest(&t, "[data-prof-apply]") {
            let i: usize = dom::data(&ab, "prof-apply").parse().unwrap_or(0);
            let pf = settings::s().profiles.get(i).cloned();
            let Some(pf) = pf else { return };
            let draw2 = draw_c.clone();
            api::spawn(async move {
                match api::post("/profiles/apply", json!({ "id": util::vstr(&pf, "id") })).await {
                    Ok(r) => {
                        settings::set_s(|s| {
                            s.model = util::vstr(&r, "model");
                            s.perm = util::vstr(&r, "permission_mode");
                            s.lvl = r.get("thinking_level").and_then(|x| x.as_f64()).unwrap_or(2.0);
                            s.active_profile = util::vstr(&pf, "id");
                        });
                        settings::apply(true);
                        draw2();
                        ui_kit::toast(&i18n::t("prof_applied"));
                    }
                    Err(e) => ui_kit::toast(&e),
                }
            });
            return;
        }
        if let Some(db) = dom::closest(&t, "[data-prof-del]") {
            let i: usize = dom::data(&db, "prof-del").parse().unwrap_or(0);
            settings::set_s(|s| { s.profiles.remove(i); });
            settings::apply(true);
            draw_c();
            return;
        }
        if dom::closest(&t, "[data-prof-save]").is_some() {
            let draw_p = draw_c.clone();
            ui_kit::prompt_box(&i18n::t("prof_pname"), None, None, None, move |name: Option<String>| {
                let Some(name) = name else { return };
                settings::set_s(|s| {
                    s.profiles.push(json!({
                        "id": format!("prof_{}", id36(js_sys::Date::now() as u64)),
                        "name": name,
                        "model": s.model,
                        "permission_mode": s.perm,
                        "thinking_level": crate::settings_core::clamp_lvl(),
                    }));
                });
                settings::apply(true);
                draw_p();
            });
        }
        let _ = &lst_c;
    });
}

fn paint_exp(ct: &El) {
    set_class(ct, "");
    dom::html(ct,
        "<div class=\"abt-btns\">\
        <button class=\"btn\" data-expall></button>\
        <button class=\"btn\" data-impall></button>\
        </div>\
        <div class=\"abt-note\" id=\"imp-note\" hidden></div>\
        <input type=\"file\" id=\"imp-file\" accept=\"application/json,.json\" hidden>");
    let Some(expall) = dom::qs_in(ct, "[data-expall]") else { return };
    let Some(impall) = dom::qs_in(ct, "[data-impall]") else { return };
    let Some(note) = dom::qs_in(ct, "#imp-note") else { return };
    let Some(file_inp) = dom::qs_in(ct, "#imp-file") else { return };
    dom::text(&expall, &i18n::t("expAll"));
    dom::text(&impall, &i18n::t("impAll"));

    dom::on_click0(&expall, move || {
        api::spawn(async move {
            let win = dom::win();
            let init = web_sys::RequestInit::new();
            init.set_method("GET");
            let headers = web_sys::Headers::new().ok();
            if let Some(h) = &headers {
                let _ = h.set("X-Parable-Token", &api::token());
            }
            if let Some(h) = headers { init.set_headers(&h); }
            match js_sys::Promise::from(win.fetch_with_str_and_init("/api/sessions/export", &init)).await {
                Ok(resp) => {
                    let r: web_sys::Response = resp.dyn_into().unwrap();
                    if !r.ok() {
                        ui_kit::toast(&format!("HTTP {}", r.status()));
                        return;
                    }
                    let Ok(blob_p) = js_sys::Promise::from(r.blob().unwrap()).await else { return };
                    let blob: web_sys::Blob = blob_p.dyn_into().unwrap();
                    let Ok(u) = web_sys::Url::create_object_url_with_blob(&blob) else { return };
                    let a = dom::create("a");
                    let cd = r.headers().get("Content-Disposition").ok().flatten().unwrap_or_default();
                    let fname = cd.split('"').nth(1).unwrap_or("parable-sessions.json");
                    dom::attr(&a, "href", &u);
                    dom::attr(&a, "download", fname);
                    dom::append(&dom::body(), &a);
                    let _ = a.unchecked_ref::<HtmlElement>().click();
                    dom::remove(&a);
                    dom::set_timeout(5000, move || { let _ = web_sys::Url::revoke_object_url(&u); });
                }
                Err(e) => {
                    let msg = e.as_string().unwrap_or_else(|| "fetch failed".to_string());
                    ui_kit::toast(&msg);
                }
            }
        });
    });

    let file_c = file_inp.clone();
    let note_c = note.clone();
    dom::on_click0(&impall, move || {
        let _ = file_c.unchecked_ref::<HtmlInputElement>().click();
    });
    let file_ev = file_inp.clone();
    let file_async = file_inp.clone();
    dom::on_event(&file_inp, "change", move |_| {
        let Some(files) = file_ev.unchecked_ref::<HtmlInputElement>().files() else { return };
        let Some(file) = files.get(0) else { return };
        dom::set_hidden(&note_c, false);
        dom::text(&note_c, &i18n::t("imp_reading"));
        let note2 = note_c.clone();
        let file2 = file.clone();
        let file_reset = file_async.clone();
        api::spawn(async move {
            let text = match js_sys::Promise::from(file2.text()).await {
                Ok(t) => t.as_string().unwrap_or_default(),
                Err(_) => {
                    dom::text(&note2, &i18n::t("imp_badjson"));
                    ui_kit::toast(&i18n::t("imp_badjson"));
                    return;
                }
            };
            let payload: Value = match serde_json::from_str(&text) {
                Ok(p) => p,
                Err(_) => {
                    dom::text(&note2, &i18n::t("imp_badjson"));
                    ui_kit::toast(&i18n::t("imp_badjson"));
                    return;
                }
            };
            match api::post("/sessions/import", payload).await {
                Ok(r) => {
                    let skipped = util::varr(&r, "skipped");
                    let imported = util::vnum(&r, "imported", 0.0) as i64;
                    let renamed = util::vnum(&r, "renamed", 0.0) as i64;
                    let mut msg = i18n::tf("imp_done", &[("n", &imported.to_string()), ("r", &renamed.to_string())]);
                    if !skipped.is_empty() {
                        let n = skipped.len();
                        msg.push_str(&format!("\n{}", i18n::tf("imp_skipped", &[("n", &n.to_string())])));
                        let head: Vec<String> = skipped.iter().take(6).map(|x| util::to_str(x)).collect();
                        msg.push_str(&format!("\n{}", head.join("\n")));
                        if skipped.len() > 6 { msg.push_str("\n…"); }
                    }
                    dom::text(&note2, &msg);
                    dom::style(&note2, "white-space", "pre-wrap");
                    if imported > 0 {
                        crate::sidebar::load_sessions(true).await;
                        ui_kit::toast(&i18n::tf("imp_toast", &[("n", &imported.to_string())]));
                    } else {
                        ui_kit::toast(&i18n::t("imp_none"));
                    }
                }
                Err(e) => {
                    dom::text(&note2, &e);
                    ui_kit::toast(&e);
                }
            }
            let _ = file_reset.unchecked_ref::<HtmlInputElement>().set_value("");
        });
    });
}

fn paint_danger(ct: &El) {
    set_class(ct, "");
    dom::html(ct, "<button class=\"btn\" style=\"color:var(--danger-text);border-color:var(--danger-text)\"></button>");
    let Some(btn) = dom::first_child(ct) else { return };
    dom::text(&btn, &i18n::t("dangerBtn"));
    dom::on_click0(&btn, move || {
        ui_kit::confirm_box(&i18n::t("cfClearAll"), move |ok| {
            if !ok { return; }
            api::spawn(async move {
                match api::post("/sessions/clear-all", json!({})).await {
                    Ok(r) => {
                        let n = r.get("deleted").and_then(|x| x.as_i64()).unwrap_or(0);
                        ui_kit::toast(&i18n::tf("dangerDone", &[("n", &n.to_string())]));
                        crate::sidebar::load_sessions(true).await;
                        if let Some(cv) = state::conv() {
                            if !util::vstr(&cv, "id").is_empty() {
                                crate::session_ops::new_chat();
                            }
                        }
                    }
                    Err(e) => ui_kit::toast(&e),
                }
            });
        });
    });
}

fn paint_about(ct: &El) {
    set_class(ct, "");
    let ver = crate::events::app_ver();
    dom::html(ct, &format!(
        "<div class=\"abt\">\
        <div class=\"abt-row\"><b>Parable</b><span class=\"abt-ver\">v{}</span></div>\
        <p class=\"abt-desc\">{}</p>\
        <div class=\"abt-btns\">\
        <a class=\"abt-btn\" data-sys href=\"https://github.com/eason56789/parable\" target=\"_blank\" rel=\"noopener\">{ic1}<span>GitHub</span></a>\
        <a class=\"abt-btn bili\" data-sys href=\"https://space.bilibili.com/88981336\" target=\"_blank\" rel=\"noopener\">{ic2}<span>Bilibili</span></a>\
        <button class=\"abt-btn\" data-chkupd>{ic3}<span>{}</span></button>\
        </div>\
        <p class=\"abt-note\">{}</p>\
        <div class=\"abt-upd\" id=\"abt-upd\" hidden></div>\
        </div>",
        if ver.is_empty() { "…".into() } else { ver },
        util::esc(&i18n::t("ab_tagline")),
        i18n::t("ab_check"),
        util::esc(&i18n::t("ab_lic")),
        ic1 = icons::ic("gh"),
        ic2 = icons::ic("bili"),
        ic3 = icons::ic("refresh"),
    ));
    let Some(chk) = dom::qs_in(ct, "[data-chkupd]") else { return };
    dom::on_click0(&chk, || api::spawn(async { settings::check_update(true).await; }));
    let ct_c = ct.clone();
    api::spawn(async move {
        let Ok(st) = api::get("/status").await else { return };
        let v = st.get("version").and_then(|x| x.as_str()).unwrap_or_default();
        if v.is_empty() { return; }
        if let Some(el) = dom::qs_in(&ct_c, ".abt-ver") {
            dom::text(&el, &format!("v{}", v));
        }
    });
}

fn paint_server(ct: &El) {
    set_class(ct, "");
    dom::html(ct,
        "<div class=\"abt-btns\">\
        <button class=\"abt-btn\" data-opweb></button>\
        <button class=\"abt-btn\" data-srvstop></button>\
        </div>\
        <div class=\"abt-note\" id=\"srv-meta\"></div>\
        <div class=\"abt-note\" style=\"color:var(--danger-text)\"></div>");
    let Some(opweb) = dom::qs_in(ct, "[data-opweb]") else { return };
    let Some(srvstop) = dom::qs_in(ct, "[data-srvstop]") else { return };
    let Some(meta) = dom::qs_in(ct, "#srv-meta") else { return };
    let notes: Vec<El> = dom::qsa_in(ct, ".abt-note");
    if let Some(warn) = notes.get(1) {
        dom::text(warn, if settings::s().lang == "zh" {
            "链接含本机访问凭证，请勿转发到其他设备或截图外发。"
        } else {
            "This link carries a local access token — do not share it or screenshot it."
        });
    }
    dom::html(
        &opweb,
        &format!(
            "{}<span>{}</span>",
            icons::ic("globe"),
            util::esc(&i18n::t("srv_open"))
        ),
    );
    dom::html(
        &srvstop,
        &format!(
            "{}<span>{}</span>",
            icons::ic("stop"),
            util::esc(&i18n::t("srv_stop"))
        ),
    );

    let meta_c = meta.clone();
    let paint_meta = {
        let meta_c = meta_c.clone();
        move |st: Value| {
            let ms = st.get("uptimeMs").and_then(|x| x.as_f64()).unwrap_or(0.0);
            let up = crate::chat_msg::fmt_dur(ms.max(1000.0));
            let origin = dom::win().location().origin().unwrap_or_default();
            let txt = i18n::tf("srv_meta", &[("url", &origin), ("up", &up)]);
            if dom::get_text(&meta_c) != txt {
                dom::text(&meta_c, &txt);
            }
        }
    };
    let paint_meta_c = paint_meta.clone();
    api::spawn(async move {
        if let Ok(st) = api::get("/status").await { paint_meta_c(st); }
    });

    // 重绘服务端页时先清掉上一轮的 1s 轮询，避免多个定时器叠加（原先句柄被丢弃，
    // 反复进出该子页会累积 N 个 1s 定时器，并拖住旧面板 DOM）。
    if let Some(old) = srv_poll() {
        dom::clear_interval(old);
    }
    let ct_c = ct.clone();
    let meta_c2 = meta.clone();
    let paint_meta_c2 = paint_meta.clone();
    let timer = dom::set_interval(1000, move || {
        if !dom::contains(&ct_c, &meta_c2) {
            if let Some(id) = srv_poll() {
                dom::clear_interval(id);
            }
            set_srv_poll(None);
            return;
        }
        let pm = paint_meta_c2.clone();
        api::spawn(async move {
            if let Ok(st) = api::get("/status").await { pm(st); }
        });
    });
    set_srv_poll(Some(timer));

    dom::on_click0(&opweb, move || {
        let origin = dom::win().location().origin().unwrap_or_default();
        let url = format!("{}/?token={}", origin, encode_uri_component(&api::token()));
        api::spawn(async move {
            match api::post("/service/open", json!({ "url": url })).await {
                Ok(_) => ui_kit::toast(&i18n::t("srv_opened")),
                Err(_) => {
                    crate::chat_run::copy_text(&url, false);
                    ui_kit::toast(&i18n::t("link_copied"));
                }
            }
        });
    });

    dom::on_click0(&srvstop, move || {
        ui_kit::confirm_box(&i18n::t("srv_stopq"), move |ok| {
            if !ok { return; }
            api::spawn(async move {
                let _ = api::post("/shutdown", json!({})).await;
                ui_kit::toast(&i18n::t("srv_stopped"));
            });
        });
    });
}

fn encode_uri_component(s: &str) -> String {
    js_sys::encode_uri_component(s).as_string().unwrap_or_default()
}

fn paint_update(ct: &El) {
    set_class(ct, "");
    dom::html(ct, &format!(
        "<div class=\"abt-btns\"><button class=\"abt-btn\" data-chk2>{ic}<span>{}</span></button></div>\
        <div class=\"abt-upd\" id=\"abt-upd2\" hidden></div>",
        i18n::t("ab_check"),
        ic = icons::ic("refresh"),
    ));
    let Some(chk) = dom::qs_in(ct, "[data-chk2]") else { return };
    dom::on_click0(&chk, || api::spawn(async { settings::check_update(true).await; }));
}

fn paint_sp_preview(ct: &El) {
    set_class(ct, "");
    let has_conv = state::conv().map(|c| !util::vstr(&c, "id").is_empty()).unwrap_or(false);
    dom::html(ct, &format!(
        "<button class=\"btn{}\">{}</button>\
        <pre id=\"spp\" style=\"display:none;max-height:280px;overflow:auto;margin-top:12px;\
        padding:12px;border:1px solid var(--line);border-radius:10px;white-space:pre-wrap;\
        font-family:var(--mono,monospace);font-size:12px;line-height:1.5\"></pre>",
        if has_conv { "" } else { " off" },
        i18n::t("sysprev")
    ));
    let Some(btn) = dom::first_child(ct) else { return };
    dom::on_click0(&btn, move || {
        let Some(cv) = state::conv() else {
            ui_kit::toast(if settings::s().lang == "zh" { "先发一条消息建立会话" } else { "Start a chat first" });
            return;
        };
        let cid = util::vstr(&cv, "id");
        if cid.is_empty() {
            ui_kit::toast(if settings::s().lang == "zh" { "先发一条消息建立会话" } else { "Start a chat first" });
            return;
        }
        let Some(pre) = dom::by_id("spp") else { return };
        dom::style(&pre, "display", "block");
        dom::text(&pre, "…");
        api::spawn(async move {
            match api::get(&format!("/sessions/{}/prompt", cid)).await {
                Ok(r) => {
                    let sys = r.get("system").and_then(|x| x.as_str()).unwrap_or_default();
                    let msg = if sys.is_empty() { i18n::t("sysprev_empty") } else { sys.to_string() };
                    dom::text(&pre, &msg);
                }
                Err(e) => dom::text(&pre, &format!("{}{}", i18n::t("sysprev_fail"), e)),
            }
        });
    });
}

// --------------------------------------------------------------------------
// Init
// --------------------------------------------------------------------------

pub fn init() {
    if let Some(st) = dom::ls_get("cd-settab") {
        if !sc(&st).is_empty() || TAB.contains(&st.as_str()) {
            crate::settings_core::set_tab(st);
        }
    }
}
