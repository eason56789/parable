//! 原生桌面端设置窗口：21 个 tab + 手机配对二维码。
//!
//! 入口签名由内核固定：`pub fn window(ctx: &egui::Context, p: &Palette)`，
//! 当 `st.settings_open` 为 true 时由 `ui/mod.rs` 每帧调用。
//!
//! 每个 tab 用模块内 `OnceLock<Mutex<Cache>>` 缓存草稿与已加载片段；
//! 表单编辑本地草稿，保存时走 `events::patch_config_then` / 对应 REST 端点，
//! 成功 toast_ok、失败 toast_err。

use crate::events;
use crate::i18n::{t, t_or};
use crate::net;
use crate::state::{with, with_mut};
use crate::theme::Palette;
use crate::ui::usage;
use crate::ui::widgets;
use crate::util::{looks_masked, s, vbool, vnum, vstr, vstr_or, varr};
use egui::{Align, Color32, Id, Layout, RichText, ScrollArea, Vec2};
use serde_json::{json, Value};
use std::collections::HashMap;
use std::sync::{Mutex, MutexGuard, OnceLock};

// ---------------------------------------------------------------------------
// 21 个 tab（id 与顺序对齐 crates/ui/src/pages_misc.rs）
//  g 通用 · s 网络搜索 · v 语音输入 · net 网络与隐私 · a 外观 · bg 个性化背景
//  n 动画 · m 模型设置 · p 权限与思考 · ws 工作区 · phone 手机连接 · mem 记忆
//  u 使用统计 · d 数据 · arch 归档对话 · ab 关于 · sp 提示词 · inj 提示词注入
//  mcp MCP 服务器 · hk 钩子 · bh Agent 行为
// ---------------------------------------------------------------------------

const TABS: &[(&str, &str)] = &[
    ("g", "s_g"),
    ("s", "s_s"),
    ("v", "s_v"),
    ("net", "s_net"),
    ("a", "s_a"),
    ("bg", "s_bg"),
    ("n", "s_n"),
    ("m", "s_m"),
    ("p", "s_p"),
    ("ws", "s_ws"),
    ("phone", "s_phone"),
    ("mem", "s_mem"),
    ("u", "s_u"),
    ("d", "s_d"),
    ("arch", "s_arch"),
    ("ab", "s_ab"),
    ("sp", "s_sp"),
    ("inj", "s_inj"),
    ("mcp", "s_mcp"),
    ("hk", "s_hk"),
    ("bh", "s_bh"),
];

const GROUPS: &[(&str, &[&str])] = &[
    ("基础", &["g", "s", "v", "net", "ws", "phone"]),
    ("外观", &["a", "bg", "n"]),
    ("智能体", &["sp", "inj", "m", "p", "mem", "mcp", "hk", "bh"]),
    ("数据", &["u", "d", "arch"]),
    ("关于", &["ab"]),
];

// 缓存片段加载位标记
const F_PROV: u32 = 1 << 0;
const F_MEM: u32 = 1 << 1;
const F_SKILL: u32 = 1 << 2;
const F_MCP: u32 = 1 << 3;
const F_PAIR: u32 = 1 << 4;
const F_RULES: u32 = 1 << 5;
const F_WS: u32 = 1 << 6;
const F_ENV: u32 = 1 << 7;
const F_BUILTIN: u32 = 1 << 8;
const F_ARCH: u32 = 1 << 9;
const F_HUB: u32 = 1 << 10;

#[derive(Default)]
struct Cache {
    loaded: u32,
    draft: HashMap<String, Value>,
    providers: Vec<Value>,
    mems: Vec<Value>,
    skills: Vec<Value>,
    mcp: Vec<Value>,
    mcp_status: Value,
    pairing: Value,
    rules: Value,
    workspaces: Vec<String>,
    ws_current: String,
    env: Value,
    builtin: String,
    arch: Vec<Value>,
    hub: Vec<Value>,
    hub_q: String,
    secret_show: HashMap<String, bool>,
    sel_prov: String,
    sel_mcp: String,
    mem_edit: Option<String>,
    mem_text: String,
    mem_tag: String,
    sk_scope: String,
    sk_name: String,
    sk_desc: String,
    sk_body: String,
}

static CACHE: OnceLock<Mutex<Cache>> = OnceLock::new();

fn cache() -> MutexGuard<'static, Cache> {
    CACHE
        .get_or_init(|| Mutex::new(Cache::default()))
        .lock()
        .unwrap_or_else(|e| e.into_inner())
}

// ---------------------------------------------------------------------------
// 草稿读取 / 写入
// ---------------------------------------------------------------------------

fn dstr(c: &Cache, cfg: &Value, key: &str, def: &str) -> String {
    if let Some(v) = c.draft.get(key) {
        return v.as_str().map(String::from).unwrap_or_else(|| def.to_string());
    }
    let v = vstr_or(cfg, &[key]);
    if v.is_empty() { def.to_string() } else { v }
}

fn dbool(c: &Cache, cfg: &Value, key: &str, def: bool) -> bool {
    if let Some(v) = c.draft.get(key) {
        return v.as_bool().unwrap_or(def);
    }
    if cfg.get(key).is_some() { vbool(cfg, key) } else { def }
}

fn dnum(c: &Cache, cfg: &Value, key: &str, def: f64) -> f64 {
    if let Some(v) = c.draft.get(key) {
        return v.as_f64().unwrap_or(def);
    }
    vnum(cfg, key)
}

fn set_draft(c: &mut Cache, key: &str, v: Value) {
    c.draft.insert(key.to_string(), v);
}

/// 把本地草稿里指定的键提交到 `PATCH /api/config`，成功后清掉这些草稿。
fn save_keys(c: &mut Cache, keys: &[&str], ok_msg: &str) {
    let mut body = serde_json::Map::new();
    for k in keys {
        if let Some(v) = c.draft.get(*k) {
            body.insert(k.to_string(), v.clone());
        }
    }
    let body = Value::Object(body);
    let keys: Vec<String> = keys.iter().map(|x| x.to_string()).collect();
    let ok = ok_msg.to_string();
    events::patch_config_then(body, move |res| match res {
        Ok(_) => {
            with_mut(|st| st.toast_ok(ok));
            let mut c = cache();
            for k in &keys {
                c.draft.remove(k);
            }
        }
        Err(e) => with_mut(|st| st.toast_err(e)),
    });
}

// ---------------------------------------------------------------------------
// 加载器（后台拉取，写回缓存）
// ---------------------------------------------------------------------------

fn load_providers() {
    net::spawn(async move {
        match net::get("/api/providers").await {
            Ok(v) => {
                with_mut(|_| {
                    let mut c = cache();
                    c.providers = varr(&v, "providers").to_vec();
                    c.loaded |= F_PROV;
                });
                net::repaint();
            }
            Err(e) => with_mut(|st| st.toast_err(e)),
        }
    });
}

fn load_mems() {
    net::spawn(async move {
        match net::get("/api/memory").await {
            Ok(v) => {
                with_mut(|_| {
                    let mut c = cache();
                    c.mems = varr(&v, "memories").to_vec();
                    c.loaded |= F_MEM;
                });
                net::repaint();
            }
            Err(e) => with_mut(|st| st.toast_err(e)),
        }
    });
}

fn load_skills() {
    net::spawn(async move {
        match net::get("/api/skills").await {
            Ok(v) => {
                with_mut(|_| {
                    let mut c = cache();
                    c.skills = varr(&v, "skills").to_vec();
                    c.loaded |= F_SKILL;
                });
                net::repaint();
            }
            Err(e) => with_mut(|st| st.toast_err(e)),
        }
    });
}

fn load_mcp() {
    net::spawn(async move {
        match net::get("/api/mcp").await {
            Ok(v) => {
                with_mut(|_| {
                    let mut c = cache();
                    c.mcp = varr(&v, "servers").to_vec();
                    c.mcp_status = v.get("status").cloned().unwrap_or(json!([]));
                    c.loaded |= F_MCP;
                });
                net::repaint();
            }
            Err(e) => with_mut(|st| st.toast_err(e)),
        }
    });
}

fn load_pairing() {
    net::spawn(async move {
        match net::get("/api/pairing").await {
            Ok(v) => {
                with_mut(|_| {
                    let mut c = cache();
                    c.pairing = v;
                    c.loaded |= F_PAIR;
                });
                net::repaint();
            }
            Err(e) => with_mut(|st| st.toast_err(e)),
        }
    });
}

fn load_rules() {
    net::spawn(async move {
        match net::get("/api/permissions").await {
            Ok(v) => {
                with_mut(|_| {
                    let mut c = cache();
                    c.rules = v;
                    c.loaded |= F_RULES;
                });
                net::repaint();
            }
            Err(e) => with_mut(|st| st.toast_err(e)),
        }
    });
}

fn load_ws() {
    net::spawn(async move {
        match net::get("/api/workspaces").await {
            Ok(v) => {
                with_mut(|_| {
                    let mut c = cache();
                    c.workspaces = varr(&v, "workspaces")
                        .iter()
                        .map(|x| vstr(x, "path").clone())
                        .filter(|x| !x.is_empty())
                        .collect();
                    c.ws_current = vstr(&v, "current");
                    c.loaded |= F_WS;
                });
                net::repaint();
            }
            Err(e) => with_mut(|st| st.toast_err(e)),
        }
    });
}

fn load_env() {
    net::spawn(async move {
        match net::get("/api/environment").await {
            Ok(v) => {
                with_mut(|_| {
                    let mut c = cache();
                    c.env = v;
                    c.loaded |= F_ENV;
                });
                net::repaint();
            }
            Err(e) => with_mut(|st| st.toast_err(e)),
        }
    });
}

fn load_builtin() {
    net::spawn(async move {
        match net::get("/api/config/builtin-prompt").await {
            Ok(v) => {
                with_mut(|_| {
                    let mut c = cache();
                    c.builtin = vstr(&v, "template");
                    c.loaded |= F_BUILTIN;
                });
                net::repaint();
            }
            Err(e) => with_mut(|st| st.toast_err(e)),
        }
    });
}

fn load_arch() {
    net::spawn(async move {
        match net::get("/api/sessions").await {
            Ok(v) => {
                with_mut(|_| {
                    let mut c = cache();
                    c.arch = varr(&v, "sessions")
                        .iter()
                        .filter(|x| vbool(x, "archived"))
                        .cloned()
                        .collect();
                    c.loaded |= F_ARCH;
                });
                net::repaint();
            }
            Err(e) => with_mut(|st| st.toast_err(e)),
        }
    });
}

fn load_hub(q: &str) {
    let q = q.to_string();
    net::spawn(async move {
        let url = format!("/api/skills/hub/search?q={}", net::urlencode(&q));
        match net::get(&url).await {
            Ok(v) => {
                with_mut(|_| {
                    let mut c = cache();
                    c.hub = varr(&v, "items").to_vec();
                    c.loaded |= F_HUB;
                });
                net::repaint();
            }
            Err(e) => with_mut(|st| st.toast_err(e)),
        }
    });
}

fn ensure(tab: &str) {
    let need = match tab {
        "m" => F_PROV,
        "p" => F_RULES,
        "ws" => F_WS,
        "phone" => F_PAIR,
        "mem" => F_MEM | F_SKILL | F_HUB,
        "arch" => F_ARCH,
        "ab" => F_ENV,
        "sp" => F_BUILTIN,
        "mcp" => F_MCP,
        _ => 0,
    };
    if need == 0 {
        return;
    }
    let miss = {
        let c = cache();
        need & !c.loaded
    };
    if miss == 0 {
        return;
    }
    if miss & F_PROV != 0 {
        load_providers();
    }
    if miss & F_MEM != 0 {
        load_mems();
    }
    if miss & F_SKILL != 0 {
        load_skills();
    }
    if miss & F_MCP != 0 {
        load_mcp();
    }
    if miss & F_PAIR != 0 {
        load_pairing();
    }
    if miss & F_RULES != 0 {
        load_rules();
    }
    if miss & F_WS != 0 {
        load_ws();
    }
    if miss & F_ENV != 0 {
        load_env();
    }
    if miss & F_BUILTIN != 0 {
        load_builtin();
    }
    if miss & F_ARCH != 0 {
        load_arch();
    }
    if miss & F_HUB != 0 {
        let q = cache().hub_q.clone();
        load_hub(&q);
    }
}

// ---------------------------------------------------------------------------
// 小控件
// ---------------------------------------------------------------------------

fn pick(ui: &mut egui::Ui, p: &Palette, cur: &str, opts: &[(&str, &str)]) -> String {
    let mut sel = cur.to_string();
    ui.horizontal_wrapped(|ui| {
        for (v, label) in opts {
            let r = widgets::pill(ui, label, &sel == *v, p.accent);
            if r.clicked() {
                sel = v.to_string();
            }
        }
    });
    sel
}

// ---------------------------------------------------------------------------
// 入口
// ---------------------------------------------------------------------------

pub fn window(ctx: &egui::Context, p: &Palette) {
    if !with(|s| s.settings_open) {
        return;
    }
    let mut close = false;
    let resp = egui::Modal::new(Id::unique("parable_settings")).show(ctx, |ui| {
        // Fixed overall width; the two columns below are allocated explicit rectangles so the
        // modal size never depends on (or is blown open by) scroll-area width negotiation.
        ui.set_width(940.0);
        ui.vertical(|ui| {
            ui.horizontal(|ui| {
                ui.label(RichText::new(t("set")).strong().size(17.0));
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if ui.button("✕").clicked() {
                        close = true;
                    }
                });
            });
            ui.add_space(6.0);
            ui.horizontal_top(|ui| {
                // NB: `ScrollArea` inherits the parent `ui`'s layout — these explicit
                // top-down columns keep both the tab list and the body vertical.
                ui.allocate_ui_with_layout(
                    Vec2::new(196.0, 548.0),
                    Layout::top_down(Align::Min),
                    |ui| sidebar(ui, p),
                );
                widgets::sep(ui);
                ui.allocate_ui_with_layout(
                    Vec2::new(716.0, 548.0),
                    Layout::top_down(Align::Min),
                    |ui| {
                        ScrollArea::vertical()
                            .id_salt("settings_body")
                            .auto_shrink([false, false])
                            .show(ui, |ui| {
                                ui.vertical(|ui| {
                                    let tab = with(|s| s.settings_tab.clone());
                                    ensure(&tab);
                                    render_tab(ui, p, &tab);
                                });
                            });
                    },
                );
            });
        });
    });
    if resp.should_close() {
        close = true;
    }
    if close {
        with_mut(|s| s.settings_open = false);
    }
}

fn sidebar(ui: &mut egui::Ui, p: &Palette) {
    let cur = with(|s| s.settings_tab.clone());
    ScrollArea::vertical()
        .id_salt("settings_tabs")
        .auto_shrink([false, false])
        .show(ui, |ui| {
            ui.vertical(|ui| {
                ui.set_min_width(180.0);
                for (gname, ids) in GROUPS {
                widgets::section(ui, gname);
                for id in *ids {
                    let label = TABS
                        .iter()
                        .find(|(k, _)| k == id)
                        .map(|(_, k)| t(k))
                        .unwrap_or_else(|| id.to_string());
                    let active = &cur == id;
                    let r = ui
                        .add(
                            egui::Button::new(RichText::new(&label).size(13.0))
                                .fill(if active { p.accent } else { Color32::TRANSPARENT })
                                .stroke(egui::Stroke::new(
                                    1.0,
                                    if active { p.accent } else { Color32::TRANSPARENT },
                                ))
                                .corner_radius(egui::CornerRadius::same(8))
                                .truncate(),
                        )
                        .on_hover_text(label);
                    if r.clicked() {
                        with_mut(|s| s.settings_tab = id.to_string());
                    }
                }
            }
            });
        });
}

fn render_tab(ui: &mut egui::Ui, p: &Palette, id: &str) {
    match id {
        "g" => tab_g(ui, p),
        "s" => tab_search(ui, p),
        "v" => tab_voice(ui, p),
        "net" => tab_net(ui, p),
        "a" => tab_appearance(ui, p),
        "bg" => tab_bg(ui, p),
        "n" => tab_anim(ui, p),
        "m" => tab_providers(ui, p),
        "p" => tab_permissions(ui, p),
        "ws" => tab_workspace(ui, p),
        "phone" => tab_phone(ui, p),
        "mem" => tab_memory(ui, p),
        "u" => usage::render(ui, p),
        "d" => tab_data(ui, p),
        "arch" => tab_archived(ui, p),
        "ab" => tab_about(ui, p),
        "sp" => tab_prompt(ui, p),
        "inj" => tab_injection(ui, p),
        "mcp" => tab_mcp(ui, p),
        "hk" => tab_hooks(ui, p),
        "bh" => tab_behavior(ui, p),
        _ => {
            widgets::muted(ui, "unknown tab");
        }
    }
}

// ---------------------------------------------------------------------------
// g 通用
// ---------------------------------------------------------------------------

fn tab_g(ui: &mut egui::Ui, p: &Palette) {
    let cfg = with(|s| s.config.clone());
    let mut c = cache();

    widgets::section(ui, t_or("gen", "通用", "General"));
    let mut name = dstr(&c, &cfg, "name", "");
    if widgets::row(ui, t_or("name", "显示名称", "Name"), "", |ui| {
        widgets::input_single(ui, &mut name, "Parable")
    }).changed()
    
    {
        set_draft(&mut c, "name", json!(name));
    }

    let mut lang = dstr(&c, &cfg, "lang", "auto");
    widgets::row(ui, t_or("lang", "界面语言", "Language"), "", |ui| {
        lang = pick(ui, p, &lang, &[("auto", "自动"), ("zh", "中文"), ("en", "English")]);
    });
    set_draft(&mut c, "lang", json!(lang));

    let mut think = dbool(&c, &cfg, "think", true);
    widgets::row(ui, t_or("think", "显示思考过程", "Show thinking"), "", |ui| {
        ui.checkbox(&mut think, "");
    });
    set_draft(&mut c, "think", json!(think));

    let mut follow = dstr(&c, &cfg, "followup_mode", "queue");
    widgets::row(
        ui,
        t_or("followupMode", "追问模式", "Follow-up mode"),
        "",
        |ui| {
            follow = pick(
                ui,
                p,
                &follow,
                &[("queue", "排队"), ("steer", "打断"), ("none", "不追问")],
            );
        },
    );
    set_draft(&mut c, "followup_mode", json!(follow));

    let mut enter = dstr(&c, &cfg, "enter_mode", "enter");
    widgets::row(ui, t_or("enterMode", "发送快捷键", "Send key"), "", |ui| {
        enter = pick(ui, p, &enter, &[("enter", "Enter"), ("ctrl", "Ctrl+Enter")]);
    });
    set_draft(&mut c, "enter_mode", json!(enter));

    let mut notify = dbool(&c, &cfg, "notify", true);
    widgets::row(ui, t_or("notify", "桌面通知", "Notifications"), "", |ui| {
        ui.checkbox(&mut notify, "");
    });
    set_draft(&mut c, "notify", json!(notify));

    let mut sound = dbool(&c, &cfg, "notify_sound", false);
    widgets::row(ui, t_or("notifySound", "提示音", "Sound"), "", |ui| {
        ui.checkbox(&mut sound, "");
    });
    set_draft(&mut c, "notify_sound", json!(sound));

    let mut retain = dstr(&c, &cfg, "session_retention_days", "30");
    widgets::row(
        ui,
        t_or("retention", "对话保留天数", "Session retention"),
        "",
        |ui| {
            retain = pick(
                ui,
                p,
                &retain,
                &[("0", "永久"), ("7", "7 天"), ("30", "30 天"), ("90", "90 天")],
            );
        },
    );
    set_draft(&mut c, "session_retention_days", json!(retain));

    let mut prefs = dstr(&c, &cfg, "prefs", "");
    if widgets::row(ui, t_or("prefs", "偏好备注", "Prefs"), "", |ui| {
        ui.add(egui::TextEdit::multiline(&mut prefs).desired_rows(3))
    })
    .changed()
    {
        set_draft(&mut c, "prefs", json!(prefs));
    }

    ui.add_space(8.0);
    if ui.button(t_or("save", "保存", "Save")).clicked() {
        save_keys(
            &mut c,
            &[
                "name",
                "lang",
                "think",
                "followup_mode",
                "enter_mode",
                "notify",
                "notify_sound",
                "session_retention_days",
                "prefs",
            ],
            &t_or("saved", "已保存", "Saved"),
        );
    }
}

// ---------------------------------------------------------------------------
// s 网络搜索
// ---------------------------------------------------------------------------

fn tab_search(ui: &mut egui::Ui, p: &Palette) {
    let cfg = with(|s| s.config.clone());
    let mut c = cache();

    widgets::section(ui, t_or("search", "网络搜索", "Web search"));
    let mut pref = dstr(&c, &cfg, "search_pref", "auto");
    widgets::row(ui, t_or("searchPref", "默认策略", "Search provider"), "", |ui| {
        pref = pick(
            ui,
            p,
            &pref,
            &[
                ("auto", "自动"),
                ("anysearch", "AnySearch"),
                ("multi", "多源聚合"),
                ("deepseek", "DeepSeek"),
            ],
        );
    });
    set_draft(&mut c, "search_pref", json!(pref));

    let mut any_key = dstr(&c, &cfg, "anysearch_key", "");
    let mut show_any = c.secret_show.entry("anysearch_key".into()).or_default().clone();
    if widgets::row(ui, "AnySearch Key", "", |ui| {
        widgets::input_secret(ui, &mut any_key, "已保存，留空不改", &mut show_any)
    })
    
    {
        if !any_key.is_empty() && !looks_masked(&any_key) {
            set_draft(&mut c, "anysearch_key", json!(any_key));
        }
    }
    c.secret_show.insert("anysearch_key".into(), show_any);

    let mut ds_key = dstr(&c, &cfg, "search_key", "");
    let mut show_ds = c.secret_show.entry("search_key".into()).or_default().clone();
    if widgets::row(ui, "DeepSeek Key", "", |ui| {
        widgets::input_secret(ui, &mut ds_key, "已保存，留空不改", &mut show_ds)
    })
    
    {
        if !ds_key.is_empty() && !looks_masked(&ds_key) {
            set_draft(&mut c, "search_key", json!(ds_key));
        }
    }
    c.secret_show.insert("search_key".into(), show_ds);

    let mut providers_on = dstr(&c, &cfg, "search_providers", "");
    widgets::row(
        ui,
        t_or("searchProviders", "可用搜索源（逗号分隔）", "Enabled search sources"),
        "",
        |ui| {
            widgets::input_single(ui, &mut providers_on, "anysearch,multi,deepseek");
        },
    );
    set_draft(&mut c, "search_providers", json!(providers_on));

    ui.add_space(8.0);
    if ui.button(t_or("save", "保存", "Save")).clicked() {
        save_keys(
            &mut c,
            &["search_pref", "anysearch_key", "search_key", "search_providers"],
            &t_or("saved", "已保存", "Saved"),
        );
    }
}

// ---------------------------------------------------------------------------
// v 语音输入
// ---------------------------------------------------------------------------

fn tab_voice(ui: &mut egui::Ui, p: &Palette) {
    let cfg = with(|s| s.config.clone());
    let mut c = cache();
    let voice = cfg.get("voice").cloned().unwrap_or(json!({}));

    let mut engine = dstr(&c, &voice, "engine", "local");
    widgets::section(ui, t_or("voice", "语音输入", "Voice"));
    widgets::row(ui, t_or("engine", "识别引擎", "Engine"), "", |ui| {
        engine = pick(
            ui,
            p,
            &engine,
            &[("local", "本地 Whisper"), ("deepseek", "DeepSeek"), ("cloud", "云端")],
        );
    });

    let mut lang = dstr(&c, &voice, "language", "auto");
    widgets::row(ui, t_or("voiceLang", "识别语言", "Language"), "", |ui| {
        lang = pick(
            ui,
            p,
            &lang,
            &[
                ("auto", "自动"),
                ("zh", "中文"),
                ("en", "English"),
                ("yue", "粤语"),
                ("ja", "日本語"),
                ("ko", "한국어"),
            ],
        );
    });

    let mut preset = dstr(&c, &voice, "preset", "");
    widgets::row(ui, t_or("preset", "云端预设", "Preset"), "", |ui| {
        widgets::input_single(ui, &mut preset, "groq / zhipu");
    });

    let mut base = dstr(&c, &voice, "base_url", "");
    widgets::row(ui, t_or("baseUrl", "接口地址", "Base URL"), "", |ui| {
        widgets::input_single(ui, &mut base, "https://…");
    });

    let mut model = dstr(&c, &voice, "model", "");
    widgets::row(ui, t_or("voiceModel", "识别模型", "Model"), "", |ui| {
        widgets::input_single(ui, &mut model, "whisper-large-v3");
    });

    let mut local = dstr(&c, &voice, "local_model", "");
    widgets::row(ui, t_or("localModel", "本地模型", "Local model"), "", |ui| {
        widgets::input_single(ui, &mut local, "ggml-large-v3.bin");
    });

    let mut key = dstr(&c, &voice, "key", "");
    let mut show = c.secret_show.entry("voice_key".into()).or_default().clone();
    if widgets::row(ui, t_or("voiceKey", "API Key", "API Key"), "", |ui| {
        widgets::input_secret(ui, &mut key, "已保存，留空不改", &mut show)
    })
    
    {
        if !key.is_empty() && !looks_masked(&key) {
            let mut v = c.draft.get("voice").cloned().unwrap_or_else(|| voice.clone());
            if let Some(o) = v.as_object_mut() {
                o.insert("key".into(), json!(key));
            }
            set_draft(&mut c, "voice", v);
        }
    }
    c.secret_show.insert("voice_key".into(), show);

    let mut auto_send = dbool(&c, &voice, "auto_send", false);
    widgets::row(ui, t_or("autoSend", "识别后自动发送", "Auto send"), "", |ui| {
        ui.checkbox(&mut auto_send, "");
    });

    // 汇总 voice 对象提交
    let mut vobj = c.draft.get("voice").cloned().unwrap_or_else(|| voice.clone());
    if let Some(o) = vobj.as_object_mut() {
        o.insert("engine".into(), json!(engine));
        o.insert("language".into(), json!(lang));
        o.insert("preset".into(), json!(preset));
        o.insert("base_url".into(), json!(base));
        o.insert("model".into(), json!(model));
        o.insert("local_model".into(), json!(local));
        o.insert("auto_send".into(), json!(auto_send));
    }
    set_draft(&mut c, "voice", vobj);

    ui.add_space(8.0);
    if ui.button(t_or("save", "保存", "Save")).clicked() {
        save_keys(&mut c, &["voice"], &t_or("saved", "已保存", "Saved"));
    }
}

// ---------------------------------------------------------------------------
// net 网络与隐私
// ---------------------------------------------------------------------------

fn tab_net(ui: &mut egui::Ui, _p: &Palette) {
    let cfg = with(|s| s.config.clone());
    let mut c = cache();

    widgets::section(ui, t_or("netPrivacy", "网络与隐私", "Network & privacy"));
    let mut proxy = dstr(&c, &cfg, "http_proxy", "");
    if widgets::row(ui, t_or("httpProxy", "HTTP 代理", "HTTP proxy"), "", |ui| {
        widgets::input_single(ui, &mut proxy, "http://127.0.0.1:7890")
    }).changed()
    
    {
        set_draft(&mut c, "http_proxy", json!(proxy));
    }

    let mut noproxy = dstr(&c, &cfg, "http_no_proxy", "");
    if widgets::row(ui, t_or("httpNoProxy", "代理排除列表", "No proxy"), "", |ui| {
        widgets::input_single(ui, &mut noproxy, "localhost,127.0.0.1")
    }).changed()
    
    {
        set_draft(&mut c, "http_no_proxy", json!(noproxy));
    }

    let mut log = dbool(&c, &cfg, "model_io_log", false);
    widgets::row(ui, t_or("modelIoLog", "记录模型出入参", "Log model I/O"), "", |ui| {
        ui.checkbox(&mut log, "");
    });
    set_draft(&mut c, "model_io_log", json!(log));

    let mut headless = dbool(&c, &cfg, "browser_headless", false);
    widgets::row(ui, t_or("browserHeadless", "浏览器无头模式", "Headless browser"), "", |ui| {
        ui.checkbox(&mut headless, "");
    });
    set_draft(&mut c, "browser_headless", json!(headless));

    ui.add_space(8.0);
    if ui.button(t_or("save", "保存", "Save")).clicked() {
        save_keys(
            &mut c,
            &["http_proxy", "http_no_proxy", "model_io_log", "browser_headless"],
            &t_or("saved", "已保存", "Saved"),
        );
    }
}

// ---------------------------------------------------------------------------
// a 外观（乐观写入 st.config，theme::apply 实时生效）
// ---------------------------------------------------------------------------

fn tab_appearance(ui: &mut egui::Ui, p: &Palette) {
    let cfg = with(|s| s.config.clone());
    let mut c = cache();

    widgets::section(ui, t_or("appearance", "外观", "Appearance"));
    let mut theme = dstr(&c, &cfg, "theme", "auto");
    widgets::row(ui, t_or("theme", "主题", "Theme"), "", |ui| {
        theme = pick(
            ui,
            p,
            &theme,
            &[("light", "浅色"), ("dark", "深色"), ("auto", "跟随系统")],
        );
    });
    set_draft(&mut c, "theme", json!(theme));

    let mut font = dstr(&c, &cfg, "font", "sans");
    widgets::row(ui, t_or("font", "字体", "Font"), "", |ui| {
        font = pick(
            ui,
            p,
            &font,
            &[("sans", "无衬线"), ("serif", "衬线"), ("mono", "等宽")],
        );
    });
    set_draft(&mut c, "font", json!(font));

    let mut size = dnum(&c, &cfg, "size", 1.0) as f32;
    widgets::row(ui, t_or("size", "字号", "Font size"), "", |ui| {
        ui.add(egui::Slider::new(&mut size, 0.75..=1.5).step_by(0.05));
    });
    set_draft(&mut c, "size", json!(size));

    let mut ui_size = dnum(&c, &cfg, "ui_size", 1.0) as f32;
    widgets::row(ui, t_or("uiSize", "界面密度", "UI size"), "", |ui| {
        ui.add(egui::Slider::new(&mut ui_size, 0.8..=1.3).step_by(0.05));
    });
    set_draft(&mut c, "ui_size", json!(ui_size));

    let mut line = dnum(&c, &cfg, "line_height", 1.5) as f32;
    widgets::row(ui, t_or("lineHeight", "行高", "Line height"), "", |ui| {
        ui.add(egui::Slider::new(&mut line, 1.1..=2.2).step_by(0.05));
    });
    set_draft(&mut c, "line_height", json!(line));

    let mut code = dnum(&c, &cfg, "code_size", 13.0) as f32;
    widgets::row(ui, t_or("codeSize", "代码字号", "Code size"), "", |ui| {
        ui.add(egui::Slider::new(&mut code, 10.0..=18.0).step_by(1.0));
    });
    set_draft(&mut c, "code_size", json!(code));

    let mut density = dstr(&c, &cfg, "density", "cozy");
    widgets::row(ui, t_or("density", "紧凑度", "Density"), "", |ui| {
        density = pick(
            ui,
            p,
            &density,
            &[("airy", "宽松"), ("cozy", "舒适"), ("compact", "紧凑")],
        );
    });
    set_draft(&mut c, "density", json!(density));

    let mut width = dnum(&c, &cfg, "width", 720.0) as f32;
    widgets::row(ui, t_or("width", "正文宽度", "Content width"), "", |ui| {
        ui.add(egui::Slider::new(&mut width, 480.0..=1000.0).step_by(10.0));
    });
    set_draft(&mut c, "width", json!(width));

    let mut accent = dstr(&c, &cfg, "accent", "#4c8dff");
    widgets::row(ui, t_or("accent", "强调色", "Accent"), "", |ui| {
        ui.horizontal(|ui| {
            widgets::input_single(ui, &mut accent, "#4c8dff");
            for hex in ["#4c8dff", "#7c5cff", "#35b87a", "#e8636c", "#e0913f", "#2fbfc4"] {
                let sw = crate::util::parse_hex(hex).unwrap_or(p.accent);
                let (rect, resp) = ui.allocate_exact_size(Vec2::new(22.0, 22.0), egui::Sense::click());
                ui.painter().rect_filled(rect, egui::CornerRadius::same(6), sw);
                if accent.eq_ignore_ascii_case(hex) {
                    ui.painter().rect_stroke(
                        rect,
                        egui::CornerRadius::same(6),
                        egui::Stroke::new(1.5, ui.visuals().strong_text_color()),
                        egui::StrokeKind::Inside,
                    );
                }
                if resp.clicked() {
                    accent = hex.to_string();
                }
            }
        });
    });
    set_draft(&mut c, "accent", json!(accent));

    let mut line_nums = dbool(&c, &cfg, "code_line_numbers", true);
    widgets::row(ui, t_or("codeLineNumbers", "代码行号", "Code line numbers"), "", |ui| {
        ui.checkbox(&mut line_nums, "");
    });
    set_draft(&mut c, "code_line_numbers", json!(line_nums));

    let mut code_wrap = dbool(&c, &cfg, "code_wrap", true);
    widgets::row(ui, t_or("codeWrap", "代码自动换行", "Code wrap"), "", |ui| {
        ui.checkbox(&mut code_wrap, "");
    });
    set_draft(&mut c, "code_wrap", json!(code_wrap));

    ui.add_space(8.0);
    ui.horizontal(|ui| {
        if ui.button(t_or("apply", "应用并保存", "Apply & save")).clicked() {
            // 乐观写入当前配置，让 theme::apply 即时生效
            with_mut(|st| {
                if let Some(o) = st.config.as_object_mut() {
                    if let Some(v) = c.draft.get("theme") { o.insert("theme".into(), v.clone()); }
                    if let Some(v) = c.draft.get("size") { o.insert("size".into(), v.clone()); }
                    if let Some(v) = c.draft.get("code_size") { o.insert("code_size".into(), v.clone()); }
                    if let Some(v) = c.draft.get("ui_size") { o.insert("ui_size".into(), v.clone()); }
                    if let Some(v) = c.draft.get("density") { o.insert("density".into(), v.clone()); }
                    if let Some(v) = c.draft.get("accent") { o.insert("accent".into(), v.clone()); }
                }
            });
            save_keys(
                &mut c,
                &[
                    "theme", "font", "size", "ui_size", "line_height", "code_size", "density",
                    "width", "accent", "code_line_numbers", "code_wrap",
                ],
                &t_or("saved", "已保存", "Saved"),
            );
        }
    });
}

// ---------------------------------------------------------------------------
// bg 个性化背景
// ---------------------------------------------------------------------------

fn tab_bg(ui: &mut egui::Ui, _p: &Palette) {
    widgets::section(ui, t_or("background", "个性化背景", "Background"));
    widgets::muted(ui, "原生桌面壳的背景随主题与强调色自动派生；当前后端配置尚未提供独立壁纸/背景持久化字段。");
    widgets::muted(ui, "如需调整色调，请前往「外观」tab 修改主题与强调色。");
    ui.add_space(6.0);
    if ui.button(t_or("gotoAppearance", "前往外观", "Go to Appearance")).clicked() {
        with_mut(|s| s.settings_tab = "a".to_string());
    }
}

// ---------------------------------------------------------------------------
// n 动画
// ---------------------------------------------------------------------------

fn tab_anim(ui: &mut egui::Ui, p: &Palette) {
    let cfg = with(|s| s.config.clone());
    let mut c = cache();

    widgets::section(ui, t_or("animation", "动画", "Animation"));
    let mut anim_off = dbool(&c, &cfg, "anim_off", false);
    widgets::row(ui, t_or("animOff", "关闭全部动画", "Disable animations"), "", |ui| {
        ui.checkbox(&mut anim_off, "");
    });
    set_draft(&mut c, "anim_off", json!(anim_off));

    let mut blur_off = dbool(&c, &cfg, "blur_off", false);
    widgets::row(ui, t_or("blurOff", "关闭毛玻璃模糊", "Disable blur"), "", |ui| {
        ui.checkbox(&mut blur_off, "");
    });
    set_draft(&mut c, "blur_off", json!(blur_off));

    let mut stream = dbool(&c, &cfg, "stream", true);
    widgets::row(ui, t_or("stream", "流式输出", "Streaming"), "", |ui| {
        ui.checkbox(&mut stream, "");
    });
    set_draft(&mut c, "stream", json!(stream));

    let mut speed = dnum(&c, &cfg, "speed", 1.0) as f32;
    widgets::row(ui, t_or("animSpeed", "动画速度", "Speed"), "", |ui| {
        ui.add(egui::Slider::new(&mut speed, 0.25..=2.0).step_by(0.05));
    });
    set_draft(&mut c, "speed", json!(speed));

    let mut cd = dnum(&c, &cfg, "cd", 60.0) as f32;
    widgets::row(ui, t_or("animCd", "入场间隔 (ms)", "Stagger"), "", |ui| {
        ui.add(egui::Slider::new(&mut cd, 0.0..=300.0).step_by(5.0));
    });
    set_draft(&mut c, "cd", json!(cd));

    let mut blur = dnum(&c, &cfg, "blur", 18.0) as f32;
    widgets::row(ui, t_or("blur", "模糊强度", "Blur strength"), "", |ui| {
        ui.add(egui::Slider::new(&mut blur, 0.0..=40.0).step_by(1.0));
    });
    set_draft(&mut c, "blur", json!(blur));

    let mut char_anim = dstr(&c, &cfg, "char_anim", "rise");
    widgets::row(ui, t_or("charAnim", "逐字出场", "Char animation"), "", |ui| {
        char_anim = pick(
            ui,
            p,
            &char_anim,
            &[("rise", "上移浮现"), ("blur", "模糊放大"), ("none", "无")],
        );
    });
    set_draft(&mut c, "char_anim", json!(char_anim));

    ui.add_space(8.0);
    if ui.button(t_or("save", "保存", "Save")).clicked() {
        save_keys(
            &mut c,
            &["anim_off", "blur_off", "stream", "speed", "cd", "blur", "char_anim"],
            &t_or("saved", "已保存", "Saved"),
        );
    }
}

// ---------------------------------------------------------------------------
// m 模型设置（providers / models）
// ---------------------------------------------------------------------------

const PROV_API: &[(&str, &str)] = &[
    ("anthropic", "Anthropic Messages"),
    ("openai", "OpenAI Chat Completions"),
    ("responses", "OpenAI Responses"),
    ("opencode-free", "OpenCode 免费模型"),
];

fn tab_providers(ui: &mut egui::Ui, p: &Palette) {
    let mut c = cache();
    let mut sel = c.sel_prov.clone();

    ui.horizontal(|ui| {
        // 左：供应商列表
        ui.vertical(|ui| {
            ui.set_min_width(210.0);
            if ui.button(format!("＋ {}", t_or("addProvider", "新增供应商", "Add provider"))).clicked() {
                let id = format!("prov_{}", crate::util::now_ms());
                c.providers.push(json!({
                    "id": id,
                    "name": "",
                    "api": "openai",
                    "baseUrl": "",
                    "enabled": true,
                    "models": []
                }));
                c.sel_prov = id.clone();
                sel = id;
            }
            ui.add_space(4.0);
            let provs_snapshot = c.providers.clone();
            for prov in provs_snapshot.iter() {
                let name = vstr(prov, "name");
                let id = vstr(prov, "id");
                let label = if name.is_empty() { id.clone() } else { name };
                let enabled = vbool(prov, "enabled");
                let r = widgets::pill(ui, &label, sel == id, p.accent);
                if !enabled {
                    widgets::dot(ui, p.muted, 6.0);
                }
                if r.clicked() {
                    c.sel_prov = id.clone();
                    sel = id;
                }
            }
        });
        widgets::sep(ui);
        // 右：详情
        ui.vertical(|ui| {
            let Some(idx) = c.providers.iter().position(|x| vstr(x, "id") == sel) else {
                widgets::muted(ui, &t_or("noProvider", "请选择或新增一个供应商", "Select or add a provider"));
                return;
            };
            let prov = c.providers[idx].clone();
            let mut name = vstr(&prov, "name");
            let mut api = vstr(&prov, "api");
            let mut base = vstr_or(&prov, &["baseUrl", "base_url"]);
            let mut enabled = vbool(&prov, "enabled");
            let mut key = vstr_or(&prov, &["key"]);
            let mut show = c.secret_show.entry(sel.clone()).or_default().clone();

            if widgets::row(ui, t_or("name", "名称", "Name"), "", |ui| {
                widgets::input_single(ui, &mut name, "My Provider")
            }).changed()
            
            {
                c.providers[idx]["name"] = json!(name);
            }

            widgets::row(ui, t_or("api", "接口协议", "API protocol"), "", |ui| {
                egui::ComboBox::from_id_salt("prov_api")
                    .selected_text(PROV_API.iter().find(|(k, _)| *k == api).map(|(_, v)| *v).unwrap_or(&api))
                    .show_ui(ui, |ui| {
                        for (k, v) in PROV_API {
                            ui.selectable_value(&mut api, k.to_string(), *v);
                        }
                    });
            });
            c.providers[idx]["api"] = json!(api);

            if widgets::row(ui, t_or("baseUrl", "Base URL", "Base URL"), "", |ui| {
                widgets::input_single(ui, &mut base, "https://api.example.com/v1")
            }).changed()
            
            {
                c.providers[idx]["baseUrl"] = json!(base);
            }

            if widgets::row(ui, t_or("apiKey", "API Key", "API Key"), "", |ui| {
                widgets::input_secret(ui, &mut key, "已保存，留空不改", &mut show)
            })
            
            {
                if !key.is_empty() && !looks_masked(&key) {
                    c.providers[idx]["key"] = json!(key);
                }
            }
            c.secret_show.insert(sel.clone(), show);

            widgets::row(ui, t_or("enabled", "启用", "Enabled"), "", |ui| {
                ui.checkbox(&mut enabled, "");
            });
            c.providers[idx]["enabled"] = json!(enabled);

            // 模型列表
            widgets::section(ui, t_or("models", "模型", "Models"));
            let mut models: Vec<Value> = varr(&c.providers[idx], "models").to_vec();
            let mut remove_idx: Option<usize> = None;
            for (mi, m) in models.iter_mut().enumerate() {
                ui.horizontal(|ui| {
                    let mname = vstr_or(m, &["name", "id"]);
                    ui.label(RichText::new(mname).size(12.5));
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if ui.small_button("✕").clicked() {
                            remove_idx = Some(mi);
                        }
                    });
                });
                ui.horizontal(|ui| {
                    let mut en = vbool(m, "enabled");
                    ui.checkbox(&mut en, t_or("enabled", "启用", "On"));
                    m["enabled"] = json!(en);
                    let mut vis = vbool(m, "vision");
                    ui.checkbox(&mut vis, t_or("vision", "视觉", "Vision"));
                    m["vision"] = json!(vis);
                    let mut th = vbool(m, "thinking");
                    ui.checkbox(&mut th, t_or("thinking", "思考", "Thinking"));
                    m["thinking"] = json!(th);
                });
                let mut ctx = vnum(m, "context") as f32;
                ui.horizontal(|ui| {
                    ui.label(t_or("context", "上下文", "Context"));
                    ui.add(egui::Slider::new(&mut ctx, 1024.0..=200000.0).step_by(1024.0));
                    m["context"] = json!(ctx as u64);
                });
            }
            if let Some(ri) = remove_idx {
                models.remove(ri);
            }
            if ui.button(format!("＋ {}", t_or("addModel", "添加模型", "Add model"))).clicked() {
                let mid = format!("model_{}", crate::util::now_ms());
                models.push(json!({
                    "id": mid,
                    "name": "",
                    "context": 32768,
                    "enabled": true,
                    "vision": false,
                    "thinking": false
                }));
            }
            c.providers[idx]["models"] = json!(models);

            ui.add_space(6.0);
            ui.horizontal(|ui| {
                if ui.button(t_or("test", "测试连接", "Test")).clicked() {
                    let pid = vstr(&prov, "id");
                    let model = models.first().map(|m| vstr(m, "id")).unwrap_or_default();
                    net::spawn(async move {
                        match net::post(
                            "/api/providers/test",
                            json!({ "provider_id": pid, "model": model }),
                        )
                        .await
                        {
                            Ok(v) => with_mut(|st| {
                                let msg = vstr(&v, "message");
                                st.toast_ok(if msg.is_empty() { "OK".into() } else { msg });
                            }),
                            Err(e) => with_mut(|st| st.toast_err(e)),
                        }
                    });
                }
                if ui.button(t_or("pullModels", "拉取上游模型", "Pull models")).clicked() {
                    let pid = vstr(&prov, "id");
                    net::spawn(async move {
                        let url = format!("/api/providers/{}/models", pid);
                        match net::get(&url).await {
                            Ok(v) => {
                                with_mut(|_| {
                                    let mut cc = cache();
                                    if let Some(p) = cc.providers.iter_mut().find(|x| vstr(x, "id") == pid) {
                                        p["models"] = v.get("models").cloned().unwrap_or(json!([]));
                                    }
                                });
                                net::repaint();
                            }
                            Err(e) => with_mut(|st| st.toast_err(e)),
                        }
                    });
                }
                if ui.button(t_or("deleteProvider", "删除供应商", "Delete")).clicked() {
                    let pid = vstr(&prov, "id");
                    widgets::ask_confirm(
                        t_or("confirmDelete", "确认删除", "Confirm delete"),
                        vstr(&prov, "name"),
                        t_or("delete", "删除", "Delete"),
                        true,
                        move || {
                            net::spawn(async move {
                                let body = json!({ "providers": [{ "id": pid, "deleted": true }] });
                                match net::patch("/api/config", body).await {
                                    Ok(_) => {
                                        events::load_config();
                                        events::load_models();
                                        load_providers();
                                    }
                                    Err(e) => with_mut(|st| st.toast_err(e)),
                                }
                            });
                        },
                    );
                }
            });
        });
    });

    ui.add_space(8.0);
    if ui.button(t_or("save", "保存", "Save")).clicked() {
        let payloads: Vec<Value> = c.providers.iter().map(provider_payload).collect();
        let body = json!({ "providers": payloads });
        events::patch_config_then(body, |res| match res {
            Ok(_) => {
                with_mut(|st| st.toast_ok(t_or("saved", "已保存", "Saved")));
                events::load_models();
                load_providers();
            }
            Err(e) => with_mut(|st| st.toast_err(e)),
        });
    }
}

fn provider_payload(p: &Value) -> Value {
    let mut o = serde_json::Map::new();
    o.insert("id".into(), json!(vstr(p, "id")));
    let name = vstr(p, "name");
    if !name.is_empty() {
        o.insert("name".into(), json!(name));
    }
    let api = vstr(p, "api");
    if !api.is_empty() {
        o.insert("api".into(), json!(api));
    }
    let bu = vstr_or(p, &["baseUrl", "base_url"]);
    if !bu.is_empty() {
        o.insert("baseUrl".into(), json!(bu));
    }
    if let Some(en) = p.get("enabled") {
        o.insert("enabled".into(), en.clone());
    }
    let k = vstr_or(p, &["key"]);
    if !k.is_empty() && !looks_masked(&k) {
        o.insert("key".into(), json!(k));
    }
    if let Some(models) = p.get("models") {
        o.insert("models".into(), models.clone());
    }
    Value::Object(o)
}

// ---------------------------------------------------------------------------
// p 权限与思考
// ---------------------------------------------------------------------------

fn tab_permissions(ui: &mut egui::Ui, p: &Palette) {
    let cfg = with(|s| s.config.clone());
    let mut c = cache();

    widgets::section(ui, t_or("permissions", "权限与思考", "Permissions & thinking"));
    let mut mode = dstr(&c, &cfg, "permission_mode", "ask");
    widgets::row(ui, t_or("permissionMode", "权限模式", "Permission mode"), "", |ui| {
        mode = pick(
            ui,
            p,
            &mode,
            &[("ask", "询问"), ("ws", "工作区内放行"), ("full", "全部放行")],
        );
    });
    set_draft(&mut c, "permission_mode", json!(mode));

    let mut level = dstr(&c, &cfg, "thinking_level", "0");
    widgets::row(ui, t_or("thinkingLevel", "思考等级", "Thinking level"), "", |ui| {
        level = pick(
            ui,
            p,
            &level,
            &[("0", "关闭"), ("1", "低"), ("2", "中"), ("3", "高")],
        );
    });
    set_draft(&mut c, "thinking_level", json!(level));

    let mut desktop = dbool(&c, &cfg, "desktop_takeover_allowed", false);
    widgets::row(ui, t_or("desktopAllow", "允许桌面接管", "Desktop takeover"), "", |ui| {
        ui.checkbox(&mut desktop, "");
    });
    set_draft(&mut c, "desktop_takeover_allowed", json!(desktop));

    // 权限规则表（后端 permissions.toml 管理，桌面端只读展示）
    widgets::section(ui, t_or("rules", "权限规则", "Permission rules"));
    let rules = c.rules.clone();
    for bucket in ["allow", "deny", "ask"] {
        let rows = varr(&rules, bucket);
        widgets::section(ui, bucket);
        for r in rows {
            ui.horizontal(|ui| {
                widgets::chip(ui, &vstr(r, "tool"), p.card_border, p.muted);
                ui.label(vstr(r, "path"));
                ui.label(vstr(r, "cmd"));
            });
        }
    }
    ui.add_space(4.0);
    if ui.button(t_or("save", "保存", "Save")).clicked() {
        save_keys(
            &mut c,
            &["permission_mode", "thinking_level", "desktop_takeover_allowed"],
            &t_or("saved", "已保存", "Saved"),
        );
    }
    widgets::muted(ui, t_or("rulesEditable", "规则文件由后端 permissions.toml 管理，桌面端此处只读展示。", "Rules are managed server-side in permissions.toml; read-only here."));
}

// ---------------------------------------------------------------------------
// ws 工作区
// ---------------------------------------------------------------------------

fn tab_workspace(ui: &mut egui::Ui, p: &Palette) {
    let c = cache();

    widgets::section(ui, t_or("workspace", "工作区", "Workspace"));
    let cur = c.ws_current.clone();
    if !cur.is_empty() {
        widgets::badge(ui, &cur, p.accent);
    }
    ui.add_space(4.0);
    for w in &c.workspaces {
        ui.horizontal(|ui| {
            let active = w == &cur;
            widgets::chip(
                ui,
                w,
                if active { p.accent } else { p.card_border },
                ui.visuals().text_color(),
            );
            if ui.small_button(t_or("open", "使用", "Use")).clicked() {
                let path = w.clone();
                net::spawn(async move {
                    let _ = net::post("/api/workspaces/select", json!({ "path": path })).await;
                    load_ws();
                    events::refresh_sessions();
                });
            }
            if ui.small_button("✕").clicked() {
                let path = w.clone();
                widgets::ask_confirm(
                    t_or("confirmRemove", "移除工作区", "Remove workspace"),
                    path.clone(),
                    t_or("remove", "移除", "Remove"),
                    false,
                    move || {
                        net::spawn(async move {
                            let _ = net::post("/api/workspaces/remove", json!({ "path": path })).await;
                            load_ws();
                        });
                    },
                );
            }
        });
    }

    ui.add_space(8.0);
    ui.horizontal(|ui| {
        if ui.button(t_or("pickFolder", "选择文件夹…", "Pick folder…")).clicked() {
            std::thread::spawn(|| {
                let picked = rfd::FileDialog::new().pick_folder();
                if let Some(p) = picked {
                    let path = p.display().to_string();
                    net::spawn(async move {
                        let _ = net::post("/api/workspaces/add", json!({ "path": path })).await;
                        load_ws();
                    });
                }
            });
        }
        if ui.button(t_or("reload", "刷新", "Refresh")).clicked() {
            load_ws();
        }
    });
}

// ---------------------------------------------------------------------------
// phone 手机配对
// ---------------------------------------------------------------------------

fn tab_phone(ui: &mut egui::Ui, p: &Palette) {
    let c = cache();
    let pair = c.pairing.clone();
    let loaded = c.loaded & F_PAIR != 0;

    widgets::section(ui, t_or("phonePair", "手机连接", "Pair phone"));
    if !loaded {
        widgets::muted(ui, t_or("loading", "加载中…", "Loading…"));
        return;
    }

    let link = vstr(&pair, "link");
    let host = vstr(&pair, "host");
    let port = vstr(&pair, "port");
    let name = vstr(&pair, "name");
    let remote = vbool(&pair, "remoteEnabled");

    ui.horizontal(|ui| {
        if !link.is_empty() {
            crate::qr::paint(ui, &link, 200.0);
        }
        ui.vertical(|ui| {
            widgets::row(ui, t_or("deviceName", "设备名", "Device name"), "", |ui| {
                ui.label(name);
            });
            widgets::row(ui, t_or("host", "主机", "Host"), "", |ui| {
                ui.label(host);
            });
            widgets::row(ui, t_or("port", "端口", "Port"), "", |ui| {
                ui.label(port);
            });
            widgets::row(ui, t_or("remote", "远程访问", "Remote"), "", |ui| {
                if remote {
                    widgets::badge(ui, t_or("enabled", "已启用", "On"), p.ok);
                } else {
                    widgets::badge(ui, t_or("off", "仅局域网", "LAN only"), p.muted);
                }
            });
            ui.add_space(4.0);
            ui.horizontal(|ui| {
                if ui.button(t_or("copyLink", "复制链接", "Copy link")).clicked() {
                    ui.ctx().copy_text(link.clone());
                    with_mut(|st| st.toast_ok(t_or("copied", "已复制", "Copied")));
                }
                if ui.button(t_or("refresh", "刷新", "Refresh")).clicked() {
                    load_pairing();
                }
            });
        });
    });

    let hosts = varr(&pair, "allowedHosts");
    if !hosts.is_empty() {
        widgets::section(ui, t_or("allowedHosts", "允许的主机", "Allowed hosts"));
        for h in hosts {
            ui.label(s(h).to_string());
        }
    }
    ui.add_space(4.0);
    widgets::muted(ui, t_or("phoneNote", "远程访问与允许主机由后端隧道/绑定配置决定，桌面端此处只读展示；如需开放公网，请在后端配置 bind_addr 与 allowed_hosts。", "Remote access and allowed hosts are configured server-side."));
}

// ---------------------------------------------------------------------------
// mem 记忆 + Skills + Hub
// ---------------------------------------------------------------------------

fn tab_memory(ui: &mut egui::Ui, p: &Palette) {
    tab_memories(ui, p);
    widgets::sep(ui);
    tab_skills(ui, p);
}

fn tab_memories(ui: &mut egui::Ui, _p: &Palette) {
    let mut c = cache();
    widgets::section(ui, t_or("memories", "记忆", "Memories"));

    let mems_snapshot = c.mems.clone();
    for m in &mems_snapshot {
        let mid = vstr(m, "id");
        ui.horizontal(|ui| {
            widgets::chip(ui, &vstr(m, "tag"), Color32::from_rgb(70, 90, 140), Color32::WHITE);
            ui.label(vstr(m, "text"));
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if ui.small_button("✎").clicked() {
                    c.mem_edit = Some(mid.clone());
                    c.mem_text = vstr(m, "text");
                    c.mem_tag = vstr(m, "tag");
                }
                let mid2 = mid.clone();
                if ui.small_button("✕").clicked() {
                    widgets::ask_confirm(
                        t_or("confirmDelete", "确认删除", "Delete"),
                        vstr(m, "text"),
                        t_or("delete", "删除", "Delete"),
                        true,
                        move || {
                            net::spawn(async move {
                                let _ = net::delete(&format!("/api/memory/{}", mid2)).await;
                                load_mems();
                            });
                        },
                    );
                }
            });
        });
    }

    ui.add_space(4.0);
    let editing = c.mem_edit.clone();
    widgets::row(ui, t_or("memText", "内容", "Text"), "", |ui| {
        widgets::input_single(ui, &mut c.mem_text, "…");
    });
    widgets::row(ui, t_or("memTag", "标签", "Tag"), "", |ui| {
        widgets::input_single(ui, &mut c.mem_tag, "preference");
    });
    ui.horizontal(|ui| {
        if ui.button(if editing.is_some() { t_or("update", "更新", "Update") } else { t_or("add", "添加", "Add") }).clicked() {
            let text = c.mem_text.clone();
            let tag = c.mem_tag.clone();
            if let Some(id) = editing.clone() {
                net::spawn(async move {
                    let _ = net::patch(&format!("/api/memory/{}", id), json!({ "text": text, "tag": tag })).await;
                    load_mems();
                });
                c.mem_edit = None;
                c.mem_text.clear();
                c.mem_tag.clear();
            } else if !text.is_empty() {
                net::spawn(async move {
                    let _ = net::post("/api/memory", json!({ "text": text, "tag": tag })).await;
                    load_mems();
                });
                c.mem_text.clear();
                c.mem_tag.clear();
            }
        }
        if !c.mems.is_empty() && ui.button(t_or("clearAll", "清空全部", "Clear all")).clicked() {
            widgets::ask_confirm(
                t_or("confirmClear", "清空全部记忆？", "Clear all memories?"),
                "",
                t_or("clear", "清空", "Clear"),
                true,
                || net::spawn(async move {
                    let _ = net::delete("/api/memory").await;
                    load_mems();
                }),
            );
        }
    });
}

fn tab_skills(ui: &mut egui::Ui, p: &Palette) {
    let mut c = cache();
    widgets::section(ui, t_or("skills", "Skills", "Skills"));

    let scope = c.sk_scope.clone();
    widgets::row(ui, t_or("scope", "范围", "Scope"), "", |ui| {
        c.sk_scope = pick(
            ui,
            p,
            &scope,
            &[("user", "用户"), ("project", "项目")],
        );
    });
    let scope = c.sk_scope.clone();

    for s in &c.skills {
        let sscope = vstr(s, "scope");
        if !scope.is_empty() && sscope != scope {
            continue;
        }
        let sid = vstr(s, "id");
        ui.horizontal(|ui| {
            let mut en = vbool(s, "enabled");
            if ui.checkbox(&mut en, "").changed() {
                let id2 = sid.clone();
                let sc2 = sscope.clone();
                net::spawn(async move {
                    let _ = net::post(
                        &format!("/api/skills/{}/{}", sc2, id2),
                        json!({ "enabled": en }),
                    )
                    .await;
                    load_skills();
                });
            }
            ui.label(RichText::new(vstr(s, "name")).size(13.0));
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if ui.small_button("✕").clicked() {
                    let id2 = sid.clone();
                    let sc2 = sscope.clone();
                    widgets::ask_confirm(
                        t_or("confirmDelete", "确认删除", "Delete"),
                        vstr(s, "name"),
                        t_or("delete", "删除", "Delete"),
                        true,
                        move || {
                            net::spawn(async move {
                                let _ = net::delete(&format!("/api/skills/{}/{}", sc2, id2)).await;
                                load_skills();
                            });
                        },
                    );
                }
            });
        });
        widgets::muted(ui, &vstr(s, "description"));
    }

    ui.add_space(4.0);
    widgets::row(ui, t_or("skillName", "名称", "Name"), "", |ui| {
        widgets::input_single(ui, &mut c.sk_name, "my-skill");
    });
    widgets::row(ui, t_or("skillDesc", "描述", "Description"), "", |ui| {
        widgets::input_single(ui, &mut c.sk_desc, "…");
    });
    widgets::row(ui, t_or("skillBody", "正文", "Body"), "", |ui| {
        ui.add(egui::TextEdit::multiline(&mut c.sk_body).desired_rows(3));
    });
    ui.horizontal(|ui| {
        if ui.button(t_or("addSkill", "保存 Skill", "Save skill")).clicked() {
            let name = c.sk_name.clone();
            let desc = c.sk_desc.clone();
            let body = c.sk_body.clone();
            let sc = c.sk_scope.clone();
            net::spawn(async move {
                let _ = net::post(
                    "/api/skills",
                    json!({ "name": name, "description": desc, "body": body, "scope": sc }),
                )
                .await;
                load_skills();
            });
            c.sk_name.clear();
            c.sk_desc.clear();
            c.sk_body.clear();
        }
        if ui.button(t_or("importDir", "从本地目录导入", "Import folder")).clicked() {
            std::thread::spawn(|| {
                let picked = rfd::FileDialog::new().pick_folder();
                if let Some(p) = picked {
                    let path = p.display().to_string();
                    net::spawn(async move {
                        let _ = net::post(
                            "/api/skills/import",
                            json!({ "source": "dir", "value": path, "scope": "user" }),
                        )
                        .await;
                        load_skills();
                    });
                }
            });
        }
    });

    // Hub
    widgets::section(ui, t_or("skillHub", "Skill 市场", "Skill Hub"));
    ui.horizontal(|ui| {
        widgets::input_single(ui, &mut c.hub_q, "搜索…");
        if ui.button(t_or("search", "搜索", "Search")).clicked() {
            load_hub(&c.hub_q);
        }
    });
    for h in &c.hub {
        ui.horizontal(|ui| {
            ui.label(RichText::new(vstr(h, "name")).size(13.0));
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if ui.small_button(t_or("install", "安装", "Install")).clicked() {
                    let hid = vstr(h, "id");
                    let q = c.hub_q.clone();
                    net::spawn(async move {
                        let _ = net::post("/api/skills/hub/install", json!({ "id": hid })).await;
                        load_skills();
                        load_hub(&q);
                    });
                }
            });
        });
        widgets::muted(ui, &vstr(h, "description"));
    }
}

// ---------------------------------------------------------------------------
// d 数据
// ---------------------------------------------------------------------------

fn tab_data(ui: &mut egui::Ui, p: &Palette) {
    let cfg = with(|s| s.config.clone());
    let mut c = cache();

    widgets::section(ui, t_or("data", "数据", "Data"));
    let mut retain = dstr(&c, &cfg, "session_retention_days", "30");
    widgets::row(ui, t_or("retention", "对话保留天数", "Retention"), "", |ui| {
        retain = pick(
            ui,
            p,
            &retain,
            &[("0", "永久"), ("7", "7 天"), ("30", "30 天"), ("90", "90 天")],
        );
    });
    set_draft(&mut c, "session_retention_days", json!(retain));

    ui.horizontal(|ui| {
        if ui.button(t_or("export", "导出对话", "Export sessions")).clicked() {
            std::thread::spawn(|| {
                let picked = rfd::FileDialog::new()
                    .add_filter("JSON", &["json"])
                    .save_file();
                if let Some(path) = picked {
                    net::spawn(async move {
                        match net::get("/api/sessions/export").await {
                            Ok(v) => {
                                let _ = std::fs::write(&path, v.to_string());
                                with_mut(|st| st.toast_ok(format!("导出到 {}", path.display())));
                            }
                            Err(e) => with_mut(|st| st.toast_err(e)),
                        }
                    });
                }
            });
        }
        if ui.button(t_or("import", "导入对话", "Import sessions")).clicked() {
            std::thread::spawn(|| {
                let picked = rfd::FileDialog::new()
                    .add_filter("JSON", &["json"])
                    .pick_file();
                if let Some(path) = picked {
                    net::spawn(async move {
                        match std::fs::read_to_string(&path) {
                            Ok(raw) => {
                                let body: Value = serde_json::from_str(&raw).unwrap_or(json!(raw));
                                match net::post("/api/sessions/import", body).await {
                                    Ok(_) => {
                                        events::refresh_sessions();
                                        with_mut(|st| st.toast_ok(t_or("imported", "导入完成", "Imported")));
                                    }
                                    Err(e) => with_mut(|st| st.toast_err(e)),
                                }
                            }
                            Err(e) => with_mut(|st| st.toast_err(e.to_string())),
                        }
                    });
                }
            });
        }
        if ui.button(t_or("clearAll", "清空全部对话", "Clear all sessions")).clicked() {
            widgets::ask_confirm(
                t_or("confirmClearAll", "删除全部对话？", "Delete all sessions?"),
                "",
                t_or("clear", "清空", "Clear"),
                true,
                || net::spawn(async move {
                    let _ = net::post("/api/sessions/clear-all", json!({})).await;
                    events::refresh_sessions();
                }),
            );
        }
    });

    ui.add_space(8.0);
    if ui.button(t_or("save", "保存", "Save")).clicked() {
        save_keys(&mut c, &["session_retention_days"], &t_or("saved", "已保存", "Saved"));
    }
}

// ---------------------------------------------------------------------------
// arch 归档对话
// ---------------------------------------------------------------------------

fn tab_archived(ui: &mut egui::Ui, _p: &Palette) {
    let c = cache();
    widgets::section(ui, t_or("archived", "归档对话", "Archived"));
    if c.arch.is_empty() {
        widgets::muted(ui, t_or("noArchived", "没有归档对话", "No archived sessions"));
    }
    for s in &c.arch {
        let sid = vstr(s, "id");
        let title = vstr(s, "title");
        ui.horizontal(|ui| {
            ui.label(RichText::new(if title.is_empty() { "(untitled)" } else { &title }));
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if ui.small_button(t_or("open", "打开", "Open")).clicked() {
                    events::open_session(&sid);
                }
                if ui.small_button(t_or("unarchive", "取消归档", "Unarchive")).clicked() {
                    let id2 = sid.clone();
                    net::spawn(async move {
                        let _ = net::post(&format!("/api/sessions/{}/unarchive", id2), json!({})).await;
                        load_arch();
                    });
                }
                let id3 = sid.clone();
                if ui.small_button("✕").clicked() {
                    widgets::ask_confirm(
                        t_or("confirmDelete", "确认删除", "Delete"),
                        &title,
                        t_or("delete", "删除", "Delete"),
                        true,
                        move || {
                            net::spawn(async move {
                                let _ = net::delete(&format!("/api/sessions/{}", id3)).await;
                                load_arch();
                            });
                        },
                    );
                }
            });
        });
    }
}

// ---------------------------------------------------------------------------
// ab 关于
// ---------------------------------------------------------------------------

fn tab_about(ui: &mut egui::Ui, _p: &Palette) {
    let c = cache();
    let status = with(|s| s.status.clone());
    widgets::section(ui, t_or("about", "关于", "About"));

    let version = vstr(&status, "version");
    widgets::row(ui, t_or("version", "版本", "Version"), "", |ui| {
        ui.label(if version.is_empty() { "—" } else { &version });
    });

    let env = c.env.clone();
    if !env.is_null() {
        widgets::row(ui, t_or("hostname", "主机名", "Hostname"), "", |ui| {
            ui.label(vstr(&env, "hostname"));
        });
        widgets::row(ui, t_or("os", "系统", "OS"), "", |ui| {
            ui.label(format!("{} {}", vstr(&env, "os"), vstr(&env, "arch")));
        });
        widgets::row(ui, t_or("workspace", "工作区", "Workspace"), "", |ui| {
            ui.label(vstr(&env, "workspace"));
        });
        widgets::row(ui, t_or("home", "主目录", "Home"), "", |ui| {
            ui.label(vstr(&env, "home"));
        });
        widgets::row(ui, "PID", "", |ui| {
            ui.label(vstr(&env, "pid"));
        });
    }

    ui.add_space(8.0);
    ui.horizontal(|ui| {
        if ui.button("GitHub").clicked() {
            crate::util::open_external("https://github.com/eason56789/Parable");
        }
        if ui.button(t_or("docs", "文档", "Docs")).clicked() {
            crate::util::open_external("https://github.com/eason56789/Parable/tree/main/docs");
        }
    });
}

// ---------------------------------------------------------------------------
// sp 提示词
// ---------------------------------------------------------------------------

fn tab_prompt(ui: &mut egui::Ui, _p: &Palette) {
    let cfg = with(|s| s.config.clone());
    let mut c = cache();

    widgets::section(ui, t_or("systemPrompt", "系统提示词", "System prompt"));
    let mut sp = dstr(&c, &cfg, "system_prompt", "");
    ui.add(egui::TextEdit::multiline(&mut sp).desired_rows(6));
    set_draft(&mut c, "system_prompt", json!(sp));

    let mut raw = dbool(&c, &cfg, "system_prompt_raw", false);
    widgets::row(ui, t_or("rawMode", "原始模式", "Raw mode"), "", |ui| {
        ui.checkbox(&mut raw, "");
    });
    set_draft(&mut c, "system_prompt_raw", json!(raw));

    widgets::section(ui, t_or("builtinPrompt", "内置提示词", "Built-in prompt"));
    if c.builtin.is_empty() {
        widgets::muted(ui, t_or("loading", "加载中…", "Loading…"));
    } else {
        ui.add(egui::TextEdit::multiline(&mut c.builtin).desired_rows(8).interactive(false));
    }
    ui.horizontal(|ui| {
        if ui.button(t_or("resetBuiltin", "恢复默认", "Reset to default")).clicked() {
            events::patch_config_then(json!({ "builtin_template": "" }), |res| match res {
                Ok(_) => {
                    with_mut(|st| st.toast_ok(t_or("reset", "已重置", "Reset")));
                    load_builtin();
                }
                Err(e) => with_mut(|st| st.toast_err(e)),
            });
        }
    });

    ui.add_space(8.0);
    if ui.button(t_or("save", "保存", "Save")).clicked() {
        save_keys(
            &mut c,
            &["system_prompt", "system_prompt_raw"],
            &t_or("saved", "已保存", "Saved"),
        );
    }
}

// ---------------------------------------------------------------------------
// inj 提示词注入
// ---------------------------------------------------------------------------

fn tab_injection(ui: &mut egui::Ui, _p: &Palette) {
    let cfg = with(|s| s.config.clone());
    let mut hooks = cfg
        .get("injections")
        .cloned()
        .unwrap_or(json!([]))
        .as_array()
        .cloned()
        .unwrap_or_default();

    widgets::section(ui, t_or("injections", "提示词注入", "Injections"));
    let mut remove_idx: Option<usize> = None;
    for (i, inj) in hooks.iter_mut().enumerate() {
        widgets::collapsible(
            ui,
            &format!("inj_{i}"),
            &vstr(inj, "name"),
            true,
            |ui| {
                let mut name = vstr(inj, "name");
                if widgets::row(ui, t_or("name", "名称", "Name"), "", |ui| {
                    widgets::input_single(ui, &mut name, "…")
                }).changed()
                
                {
                    inj["name"] = json!(name);
                }
                let mut pos = { let s = vstr(inj, "position"); if s.is_empty() { "after".to_string() } else { s } };
                let mut pri = vnum(inj, "priority") as i64;
                let mut role = { let s = vstr(inj, "role"); if s.is_empty() { "user".to_string() } else { s } };
                let mut content = vstr(inj, "content");
                let mut enabled = vbool(inj, "enabled");
                widgets::row(ui, t_or("position", "位置", "Position"), "", |ui| {
                    widgets::input_single(ui, &mut pos, "after");
                });
                inj["position"] = json!(pos);
                widgets::row(ui, t_or("priority", "优先级", "Priority"), "", |ui| {
                    ui.add(egui::Slider::new(&mut pri, 0..=100));
                });
                inj["priority"] = json!(pri);
                widgets::row(ui, t_or("role", "角色", "Role"), "", |ui| {
                    widgets::input_single(ui, &mut role, "user");
                });
                inj["role"] = json!(role);
                widgets::row(ui, t_or("enabled", "启用", "Enabled"), "", |ui| {
                    ui.checkbox(&mut enabled, "");
                });
                inj["enabled"] = json!(enabled);
                ui.add(egui::TextEdit::multiline(&mut content).desired_rows(3));
                inj["content"] = json!(content);
                if ui.small_button(t_or("delete", "删除", "Delete")).clicked() {
                    remove_idx = Some(i);
                }
            },
        );
    }
    if let Some(ri) = remove_idx {
        hooks.remove(ri);
    }

    if ui.button(format!("＋ {}", t_or("addInjection", "新增注入", "Add injection"))).clicked() {
        hooks.push(json!({
            "id": format!("inj_{}", crate::util::now_ms()),
            "name": "新注入",
            "enabled": true,
            "priority": 0,
            "position": "after",
            "content": "",
            "role": "user",
            "inject_depth": 1
        }));
    }

    ui.add_space(8.0);
    if ui.button(t_or("save", "保存", "Save")).clicked() {
        events::patch_config_then(json!({ "injections": hooks }), |res| match res {
            Ok(_) => with_mut(|st| st.toast_ok(t_or("saved", "已保存", "Saved"))),
            Err(e) => with_mut(|st| st.toast_err(e)),
        });
    }
}

// ---------------------------------------------------------------------------
// mcp MCP 服务器
// ---------------------------------------------------------------------------

fn tab_mcp(ui: &mut egui::Ui, p: &Palette) {
    let mut c = cache();
    let mut sel = c.sel_mcp.clone();

    ui.horizontal(|ui| {
        ui.vertical(|ui| {
            ui.set_min_width(210.0);
            if ui.button(format!("＋ {}", t_or("addMcp", "新增 MCP", "Add MCP"))).clicked() {
                let id = format!("mcp_{}", crate::util::now_ms());
                c.mcp.push(json!({
                    "id": id,
                    "name": "",
                    "type": "stdio",
                    "command": "",
                    "args": [],
                    "env": [],
                    "url": "",
                    "headers": [],
                    "enabled": true,
                    "timeout_ms": 10000
                }));
                c.sel_mcp = id.clone();
                sel = id;
            }
            let mcp_snapshot = c.mcp.clone();
            for m in &mcp_snapshot {
                let id = vstr(m, "id");
                let r = widgets::pill(ui, &vstr(m, "name"), sel == id, p.accent);
                if r.clicked() {
                    c.sel_mcp = id.clone();
                    sel = id;
                }
            }
        });
        widgets::sep(ui);
        ui.vertical(|ui| {
            let Some(idx) = c.mcp.iter().position(|x| vstr(x, "id") == sel) else {
                widgets::muted(ui, t_or("noMcp", "选择或新增一个 MCP 服务器", "Select or add an MCP server"));
                return;
            };
            let m = c.mcp[idx].clone();
            let mut name = vstr(&m, "name");
            let mut r#type = vstr(&m, "type");
            let mut command = vstr(&m, "command");
            let mut url = vstr(&m, "url");
            let mut enabled = vbool(&m, "enabled");
            let mut args: String = varr(&m, "args")
                .iter()
                .map(|x| s(x).to_string())
                .collect::<Vec<_>>()
                .join(" ");
            let mut timeout = vnum(&m, "timeout_ms") as f32;

            if widgets::row(ui, t_or("name", "名称", "Name"), "", |ui| {
                widgets::input_single(ui, &mut name, "…")
            }).changed()
            
            {
                c.mcp[idx]["name"] = json!(name);
            }
            widgets::row(ui, t_or("transport", "传输类型", "Transport"), "", |ui| {
                r#type = pick(ui, p, &r#type, &[("stdio", "stdio"), ("http", "HTTP")]);
            });
            c.mcp[idx]["type"] = json!(r#type);

            if r#type == "http" {
                if widgets::row(ui, "URL", "", |ui| {
                    widgets::input_single(ui, &mut url, "https://…")
                }).changed()
                
                {
                    c.mcp[idx]["url"] = json!(url);
                }
            } else {
                if widgets::row(ui, t_or("command", "命令", "Command"), "", |ui| {
                    widgets::input_single(ui, &mut command, "npx -y @modelcontextprotocol/server-filesystem")
                }).changed()
                
                {
                    c.mcp[idx]["command"] = json!(command);
                }
                if widgets::row(ui, t_or("args", "参数", "Args"), "", |ui| {
                    widgets::input_single(ui, &mut args, " /path/to/dir")
                }).changed()
                
                {
                    c.mcp[idx]["args"] = json!(args.split_whitespace().map(String::from).collect::<Vec<_>>());
                }
            }
            widgets::row(ui, t_or("enabled", "启用", "Enabled"), "", |ui| {
                ui.checkbox(&mut enabled, "");
            });
            c.mcp[idx]["enabled"] = json!(enabled);
            widgets::row(ui, t_or("timeout", "超时 (ms)", "Timeout"), "", |ui| {
                ui.add(egui::Slider::new(&mut timeout, 1000.0..=60000.0).step_by(1000.0));
            });
            c.mcp[idx]["timeout_ms"] = json!(timeout as u64);

            // 连接状态
            for st in varr(&c.mcp_status, "status") {
                if vstr(st, "id") == sel {
                    widgets::row(ui, t_or("status", "状态", "Status"), "", |ui| {
                        if vbool(st, "connected") {
                            widgets::badge(ui, t_or("connected", "已连接", "Connected"), p.ok);
                        } else {
                            widgets::badge(ui, vstr(st, "error"), p.err);
                        }
                    });
                }
            }

            ui.horizontal(|ui| {
                if ui.button(t_or("connect", "连接", "Connect")).clicked() {
                    let id = sel.clone();
                    net::spawn(async move {
                        let _ = net::post("/api/mcp/connect", json!({ "id": id })).await;
                        load_mcp();
                    });
                }
                if ui.button(t_or("delete", "删除", "Delete")).clicked() {
                    let id = sel.clone();
                    let label = name.clone();
                    widgets::ask_confirm(
                        t_or("confirmDelete", "确认删除", "Delete"),
                        &label,
                        t_or("delete", "删除", "Delete"),
                        true,
                        move || {
                            let mut cc = cache();
                            cc.mcp.retain(|x| vstr(x, "id") != id);
                        },
                    );
                }
            });
        });
    });

    ui.add_space(8.0);
    if ui.button(t_or("save", "保存", "Save")).clicked() {
        let servers = c.mcp.clone();
        net::spawn(async move {
            match net::post("/api/mcp", json!({ "servers": servers })).await {
                Ok(_) => with_mut(|st| st.toast_ok(t_or("saved", "已保存", "Saved"))),
                Err(e) => with_mut(|st| st.toast_err(e)),
            }
        });
    }
}

// ---------------------------------------------------------------------------
// hk 钩子
// ---------------------------------------------------------------------------

fn tab_hooks(ui: &mut egui::Ui, _p: &Palette) {
    let cfg = with(|s| s.config.clone());
    let mut hooks = cfg
        .get("hooks")
        .cloned()
        .unwrap_or(json!([]))
        .as_array()
        .cloned()
        .unwrap_or_default();

    widgets::section(ui, t_or("hooks", "钩子", "Hooks"));
    let mut remove_idx: Option<usize> = None;
    for (i, h) in hooks.iter_mut().enumerate() {
        widgets::collapsible(ui, &format!("hook_{i}"), &vstr(h, "command"), true, |ui| {
            let mut event = vstr(h, "event");
            let mut matcher = vstr(h, "matcher");
            let mut command = vstr(h, "command");
            let mut timeout = vnum(h, "timeout_ms") as f32;
            widgets::row(ui, t_or("event", "事件", "Event"), "", |ui| {
                widgets::input_single(ui, &mut event, "pre_tool_use");
            });
            h["event"] = json!(event);
            widgets::row(ui, t_or("matcher", "工具匹配", "Matcher"), "", |ui| {
                widgets::input_single(ui, &mut matcher, "*");
            });
            h["matcher"] = json!(matcher);
            widgets::row(ui, t_or("command", "命令", "Command"), "", |ui| {
                widgets::input_single(ui, &mut command, "echo hi");
            });
            h["command"] = json!(command);
            widgets::row(ui, t_or("timeout", "超时 (ms)", "Timeout"), "", |ui| {
                ui.add(egui::Slider::new(&mut timeout, 1000.0..=60000.0).step_by(1000.0));
            });
            h["timeout_ms"] = json!(timeout as u64);
            if ui.small_button(t_or("delete", "删除", "Delete")).clicked() {
                remove_idx = Some(i);
            }
        });
    }
    if let Some(ri) = remove_idx {
        hooks.remove(ri);
    }

    if ui.button(format!("＋ {}", t_or("addHook", "新增钩子", "Add hook"))).clicked() {
        hooks.push(json!({
            "event": "pre_tool_use",
            "matcher": "*",
            "command": "",
            "timeout_ms": 10000
        }));
    }

    ui.add_space(8.0);
    if ui.button(t_or("save", "保存", "Save")).clicked() {
        events::patch_config_then(json!({ "hooks": hooks }), |res| match res {
            Ok(_) => with_mut(|st| st.toast_ok(t_or("saved", "已保存", "Saved"))),
            Err(e) => with_mut(|st| st.toast_err(e)),
        });
    }
}

// ---------------------------------------------------------------------------
// bh Agent 行为
// ---------------------------------------------------------------------------

fn tab_behavior(ui: &mut egui::Ui, p: &Palette) {
    let cfg = with(|s| s.config.clone());
    let mut c = cache();

    widgets::section(ui, t_or("behavior", "Agent 行为", "Agent behavior"));
    let mut comp = dbool(&c, &cfg, "compaction_enabled", true);
    widgets::row(ui, t_or("compaction", "上下文压缩", "Auto compaction"), "", |ui| {
        ui.checkbox(&mut comp, "");
    });
    set_draft(&mut c, "compaction_enabled", json!(comp));

    let mut comp_pct = dnum(&c, &cfg, "compaction_pct", 80.0) as f32;
    widgets::row(ui, t_or("compactionPct", "压缩阈值 %", "Threshold"), "", |ui| {
        ui.add(egui::Slider::new(&mut comp_pct, 50.0..=95.0).step_by(1.0));
    });
    set_draft(&mut c, "compaction_pct", json!(comp_pct));

    let mut auto_resolve = dbool(&c, &cfg, "ask_auto_resolve", false);
    widgets::row(ui, t_or("autoResolve", "自动放行简单权限", "Auto resolve"), "", |ui| {
        ui.checkbox(&mut auto_resolve, "");
    });
    set_draft(&mut c, "ask_auto_resolve", json!(auto_resolve));

    let mut keep = dbool(&c, &cfg, "keep_awake", false);
    widgets::row(ui, t_or("keepAwake", "保持唤醒", "Keep awake"), "", |ui| {
        ui.checkbox(&mut keep, "");
    });
    set_draft(&mut c, "keep_awake", json!(keep));

    let mut warn = dnum(&c, &cfg, "ctx_warn_pct", 90.0) as f32;
    widgets::row(ui, t_or("ctxWarn", "上下文告警 %", "Context warn"), "", |ui| {
        ui.add(egui::Slider::new(&mut warn, 70.0..=99.0).step_by(1.0));
    });
    set_draft(&mut c, "ctx_warn_pct", json!(warn));

    let mut link = dstr(&c, &cfg, "link_target", "external");
    widgets::row(ui, t_or("linkTarget", "链接打开方式", "Link target"), "", |ui| {
        link = pick(
            ui,
            p,
            &link,
            &[("external", "外部浏览器"), ("internal", "内置浏览器")],
        );
    });
    set_draft(&mut c, "link_target", json!(link));

    let mut fallback = dstr(&c, &cfg, "fallback_chain", "");
    widgets::row(
        ui,
        t_or("fallbackChain", "降级模型链（逗号分隔）", "Fallback chain"),
        "",
        |ui| {
            widgets::input_single(ui, &mut fallback, "model-a,model-b");
        },
    );
    set_draft(&mut c, "fallback_chain", json!(fallback));

    ui.add_space(8.0);
    if ui.button(t_or("save", "保存", "Save")).clicked() {
        save_keys(
            &mut c,
            &[
                "compaction_enabled",
                "compaction_pct",
                "ask_auto_resolve",
                "keep_awake",
                "ctx_warn_pct",
                "link_target",
                "fallback_chain",
            ],
            &t_or("saved", "已保存", "Saved"),
        );
    }
}
