//! Port of legacy-js.txt lines 17437–17984:
//!  - 提示词页 `renderPromptPage` / `prInsertVar`
//!  - 提示词注入页 `renderInjPage` / `injOpen`
//!  - 归档页 `renderArchivePage` / `archDraw`

use crate::dom::{self, El};
use crate::util::{self, to_str, vbool, vnum, vstr};
use crate::{api, i18n, icons, settings, state, ui_kit};
use serde_json::{json, Value};
use wasm_bindgen::prelude::*;
use wasm_bindgen_futures::JsFuture;
use web_sys::FileList;

const SP_PAD: &str = "padding:38px 44px 60px";

/// 可用变量（后端 PLACEHOLDER_KEYS 是权威列表，这里只补展示名）。
const PR_VARS: [(&str, &str); 15] = [
    ("cur_date", "日期"),
    ("datetime", "日期时间"),
    ("model_name", "模型"),
    ("os", "操作系统"),
    ("locale", "语言环境"),
    ("timezone", "时区"),
    ("system_version", "系统版本"),
    ("device_info", "设备信息"),
    ("user", "用户"),
    ("char", "助手"),
    ("workspace", "工作区"),
    ("permission_mode", "权限模式"),
    ("mode", "对话模式"),
    ("link_target", "链接方式"),
    ("session_id", "会话 ID"),
];

const INJ_POSITIONS: [&str; 5] = [
    "before_system",
    "after_system",
    "top_of_chat",
    "bottom_of_chat",
    "at_depth",
];

crate::gcell!(arch_q: String = String::new());

/// `spHead(title, desc, extra)` — 复用设置页标题头（与 memory_skills 内同名实现一致）。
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

/// 位置提示文案（`inj_pos_h` 是嵌套对象，i18n::t 只取字符串，这里直读原始表）。
fn pos_hint(p: &str) -> String {
    let lang = settings::s().lang;
    let raw = include_str!("i18n.json");
    let tbl: Value = serde_json::from_str(raw).unwrap_or(Value::Null);
    for l in [lang.as_str(), "zh"] {
        if let Some(v) = tbl
            .get(l)
            .and_then(|m| m.get("inj_pos_h"))
            .and_then(|m| m.get(p))
        {
            return to_str(v);
        }
    }
    String::new()
}

/// 读取第一个被选文件的文本；失败返回 None。
async fn read_file_text(input: &El) -> Option<String> {
    let files = js_sys::Reflect::get(input, &JsValue::from_str("files")).ok()?;
    let files: FileList = files.dyn_into().ok()?;
    let f = files.item(0)?;
    match JsFuture::from(f.text()).await {
        Ok(v) => Some(v.as_string().unwrap_or_default()),
        Err(_) => None,
    }
}

/// 把 `{{key}}` 插到 textarea 的光标处，并把光标挪到插入内容之后。
pub fn pr_insert_var(ta: &El, key: &str) {
    let Some(ta) = ta.dyn_ref::<web_sys::HtmlTextAreaElement>() else {
        return;
    };
    let snippet = format!("{{{{{}}}}}", key);
    let cur = ta.value();
    let len_u16 = cur.encode_utf16().count();
    let s = ta
        .selection_start()
        .ok()
        .flatten()
        .map(|v| v as usize)
        .unwrap_or(len_u16);
    let e = ta
        .selection_end()
        .ok()
        .flatten()
        .map(|v| v as usize)
        .unwrap_or(len_u16);
    let mut units: Vec<u16> = cur.encode_utf16().collect();
    let sn: Vec<u16> = snippet.encode_utf16().collect();
    units.splice(s..e, sn.iter().copied());
    let new = String::from_utf16_lossy(&units);
    ta.set_value(&new);
    let pos = s + sn.len();
    let _ = ta.set_selection_range(pos as u32, pos as u32);
    ta.focus();
    settings::set_s(|st| st.system_prompt = new);
    settings::apply(false);
}

/// 提示词页（复刻 RikkaHub）。
pub fn render_prompt_page(host: &El) {
    let vars: String = PR_VARS
        .iter()
        .map(|(k, label)| {
            format!(
                "<button type=\"button\" class=\"prchip\" data-prvar=\"{k}\" title=\"{t}\">{l}<code>{{{{{k}}}}}</code></button>",
                k = k,
                t = util::esc(&format!("{{{{{k}}}}}")),
                l = util::esc(label)
            )
        })
        .collect();

    let s = settings::s();
    let cards = format!(
        concat!(
            // 第一张卡：内置提示词本身（用户直接编辑的主文本）。
            "<div class=\"prcard\"><div class=\"prhd\"><h3>{builtin}</h3>",
            "<span class=\"prbadge\" id=\"pr-cust\" hidden>{cust}</span>",
            "<span class=\"sp\"></span>",
            "<button type=\"button\" class=\"prbtn\" id=\"pr-reset\" title=\"{reset}\">{ic_refresh}</button>",
            "<button type=\"button\" class=\"prbtn\" id=\"pr-full\" title=\"{full}\">{ic_expand}</button>",
            "<button type=\"button\" class=\"prbtn\" id=\"pr-import\" title=\"{import}\">{ic_dl}</button>",
            "</div>",
            "<textarea class=\"prta prta-lg\" id=\"pr-ta\" spellcheck=\"false\" placeholder=\"{builtin_ph}\">{builtin_tpl}</textarea>",
            "<div class=\"prvars\"><b>{builtin_h}</b>",
            "<div class=\"prvars\"><b>{vars} <span style=\"font-weight:400;opacity:.7\">· {vars_hint}</span></b>",
            "<div class=\"prchips\">{vars_html}</div></div></div></div>",

            "<div class=\"prcard\">",
            "<div class=\"prrow\"><span class=\"lb\">{nick}</span>",
            "<input id=\"pr-nick\" type=\"text\" value=\"{nick_v}\" placeholder=\"user\">",
            "<span class=\"hp\">{nick_h}</span></div>",
            "<div class=\"prrow\"><span class=\"lb\">{assistant}</span>",
            "<input id=\"pr-char\" type=\"text\" value=\"{char_v}\" placeholder=\"Parable\">",
            "<span class=\"hp\">{assistant_h}</span></div>",
            "<div class=\"prrow\"><span class=\"lb\">{locale}</span>",
            "<input id=\"pr-loc\" type=\"text\" value=\"{loc_v}\" placeholder=\"zh-CN\">",
            "<span class=\"hp\">{locale_h}</span></div></div>",

            // 附加说明：追加在内置提示词之后（保留 systemPrompt 字段语义）。
            "<div class=\"prcard\"><div class=\"prhd\"><h3>{sysprompt}</h3><span class=\"sp\"></span></div>",
            "<textarea class=\"prta\" id=\"pr-extra\" spellcheck=\"false\" style=\"min-height:120px\" placeholder=\"{sysprompth}\">{sysprompt_v}</textarea></div>",

            // 原文级覆盖：非空时整条替换，优先级高于上面的系统提示词。
            "<div class=\"prcard\"><div class=\"prhd\"><h3>{raw}</h3><span class=\"sp\"></span>",
            "<button type=\"button\" class=\"prbtn\" id=\"pr-clear\" title=\"{raw_clear}\">{ic_trash}</button></div>",
            "<textarea class=\"prta\" id=\"pr-raw\" spellcheck=\"false\" style=\"min-height:170px\" placeholder=\"{raw_ph}\">{raw_v}</textarea>",
            "<div class=\"prvars\"><b style=\"font-weight:400\">{raw_h}</b></div></div>",

            "<div class=\"prcard\"><div class=\"prrow\"><span class=\"lb\">{indep}</span>",
            "<button type=\"button\" class=\"tg{on}\" id=\"pr-indep\"></button>",
            "<span class=\"hp\">{indep_h}</span></div></div>",

            "<div class=\"prcard\"><div class=\"prhd\"><h3>{preview}</h3><span class=\"sp\"></span>",
            "<button type=\"button\" class=\"prbtn\" id=\"pr-prev-btn\" title=\"{preview}\">{ic_eye}</button></div>",
            "<div class=\"prvars\"><b style=\"font-weight:400\">{preview_h}</b></div>",
            "<pre class=\"prprev\" id=\"pr-prev\" hidden></pre></div>",
        ),
        builtin = util::esc(&i18n::t("pr_builtin")),
        cust = util::esc(&i18n::t("pr_customized")),
        reset = util::esc(&i18n::t("pr_reset")),
        ic_refresh = icons::ic("refresh"),
        full = util::esc(&i18n::t("pr_full")),
        ic_expand = icons::ic("expand"),
        import = util::esc(&i18n::t("pr_import")),
        ic_dl = icons::ic("dl"),
        builtin_ph = util::esc(&i18n::t("pr_builtin_ph")),
        builtin_tpl = util::esc(&s.builtin_template),
        builtin_h = util::esc(&i18n::t("pr_builtin_h")),
        vars = util::esc(&i18n::t("pr_vars")),
        vars_hint = util::esc(&i18n::t("pr_vars_hint")),
        vars_html = vars,
        nick = util::esc(&i18n::t("pr_nickname")),
        nick_v = util::esc(&s.user_nickname),
        nick_h = util::esc(&i18n::t("pr_nickname_h")),
        assistant = util::esc(&i18n::t("pr_assistant")),
        char_v = util::esc(&s.assistant_name),
        assistant_h = util::esc(&i18n::t("pr_assistant_h")),
        locale = util::esc(&i18n::t("pr_locale")),
        loc_v = util::esc(&s.locale),
        locale_h = util::esc(&i18n::t("pr_locale_h")),
        sysprompt = util::esc(&i18n::t("sysprompt")),
        sysprompth = util::esc(&i18n::t("sysprompth")),
        sysprompt_v = util::esc(&s.system_prompt),
        raw = util::esc(&i18n::t("pr_raw")),
        raw_clear = util::esc(&i18n::t("pr_raw_clear")),
        ic_trash = icons::ic("trash"),
        raw_ph = util::esc(&i18n::t("pr_raw_ph")),
        raw_v = util::esc(&s.system_prompt_raw),
        raw_h = util::esc(&i18n::t("pr_raw_h")),
        indep = util::esc(&i18n::t("pr_indep")),
        on = if s.independent_prompt { " on" } else { "" },
        indep_h = util::esc(&i18n::t("pr_indep_h")),
        preview = util::esc(&i18n::t("pr_preview")),
        ic_eye = icons::ic("eye"),
        preview_h = util::esc(&i18n::t("pr_preview_h")),
    );
    dom::html(
        host,
        &format!(
            "<div class=\"prpg\" style=\"{pad}\">{head}{cards}{file}</div>",
            pad = SP_PAD,
            head = sp_head(&i18n::t("s_sp"), "", ""),
            cards = cards,
            file = "<input type=\"file\" id=\"pr-file\" accept=\".txt,.md,.markdown,text/plain,text/markdown\" hidden>",
        ),
    );

    // 内置提示词编辑器
    let ta = dom::qs_in(host, "#pr-ta");
    let cust_badge = dom::qs_in(host, "#pr-cust");
    let mark_custom = |badge: &Option<El>| {
        if let Some(b) = badge {
            let empty = settings::s().builtin_template.trim().is_empty();
            dom::set_hidden(b, !empty);
        }
    };
    if let Some(ta) = ta.clone() {
        let badge = cust_badge.clone();
        dom::on_input(&ta, move |v| {
            settings::set_s(|st| st.builtin_template = v);
            settings::apply(false);
            mark_custom(&badge);
        });
    }

    // 首次进入：未自定义时拉默认模板填进编辑框（拉的是模板而非渲染结果）。
    if settings::s().builtin_template.is_empty() {
        let ta = ta.clone();
        let badge = cust_badge.clone();
        api::spawn(async move {
            let Some(ta) = ta else { return };
            if !ta.is_connected() {
                return;
            }
            // 加载期间用户可能已经开始打字，别覆盖。
            if !settings::s().builtin_template.is_empty() {
                return;
            }
            match api::get("/config/builtin-prompt").await {
                Ok(r) => {
                    let tpl = vstr(&r, "template");
                    dom::set_val(&ta, &tpl);
                    mark_custom(&badge);
                }
                Err(_) => { /* 失败时留空，placeholder 会提示 */ }
            }
        });
    } else {
        mark_custom(&cust_badge);
    }

    // 恢复默认
    if let Some(btn) = dom::qs_in(host, "#pr-reset") {
        let ta = ta.clone();
        let badge = cust_badge.clone();
        dom::on_click(&btn, move |_| {
            let ta = ta.clone();
            let badge = badge.clone();
            ui_kit::confirm_box(&i18n::t("pr_reset_ask"), move |ok| {
                if !ok {
                    return;
                }
                let ta2 = ta.clone();
                let badge2 = badge.clone();
                api::spawn(async move {
                    match api::get("/config/builtin-prompt").await {
                        Ok(r) => {
                            if let Some(ta) = &ta2 {
                                let tpl = vstr(&r, "template");
                                dom::set_val(ta, &tpl);
                            }
                            settings::set_s(|st| st.builtin_template = String::new());
                            settings::apply(false);
                            mark_custom(&badge2);
                            ui_kit::toast(&i18n::t("pr_reset_done"));
                        }
                        Err(_) => ui_kit::toast(&i18n::t("pr_builtin_load_fail")),
                    }
                });
            });
        });
    }

    // 附加说明
    if let Some(extra) = dom::qs_in(host, "#pr-extra") {
        dom::on_input(&extra, |v| {
            settings::set_s(|st| st.system_prompt = v);
            settings::apply(false);
        });
    }

    // 变量胶囊
    for b in dom::qsa_in(host, "[data-prvar]") {
        let b2 = b.clone();
        let ta = ta.clone();
        dom::on_click(&b, move |_| {
            if let Some(ta) = &ta {
                pr_insert_var(ta, &dom::data(&b2, "prvar"));
            }
        });
    }

    // 全屏编辑：一个铺满的编辑层，复用 .mdl 的材料
    if let Some(btn) = dom::qs_in(host, "#pr-full") {
        let ta_opt = ta.clone();
        dom::on_click(&btn, move |_| {
            let Some(ta_el) = ta_opt.clone() else { return };
            let ov = dom::create("div");
            dom::add_cls(&ov, "mdl");
            dom::add_cls(&ov, "prfs");
            let cur = dom::val(&ta_el);
            dom::html(
                &ov,
                &format!(
                    concat!(
                        "<div class=\"mdlc\" style=\"width:min(980px,94vw);height:min(86vh,900px);display:flex;flex-direction:column\">",
                        "<div class=\"mdlh\"><h3>{sysp}</h3><button class=\"ib\" data-x>{ic_x}</button></div>",
                        "<div class=\"mdlb\" style=\"flex:1;min-height:0;display:flex;flex-direction:column;gap:10px\">",
                        "<textarea class=\"prta\" id=\"prfs-ta\" style=\"flex:1;min-height:0;resize:none\">{cur}</textarea>",
                        "<div class=\"prchips\">{vars}</div></div></div>",
                    ),
                    sysp = util::esc(&i18n::t("pr_sys")),
                    ic_x = icons::ic("x"),
                    cur = util::esc(&cur),
                    vars = vars,
                ),
            );
            dom::append(&dom::body(), &ov);
            let ov2 = ov.clone();
            dom::raf(move || dom::add_cls(&ov2, "open"));

            let big = dom::qs_in(&ov, "#prfs-ta");
            let close: std::rc::Rc<dyn Fn()> = std::rc::Rc::new({
                let ta_el = ta_el.clone();
                let big = big.clone();
                let ov = ov.clone();
                move || {
                    // 关闭时把全屏里的内容写回主 textarea 与配置。
                    if let Some(big) = &big {
                        let v = dom::val(big);
                        dom::set_val(&ta_el, &v);
                        settings::set_s(|st| st.system_prompt = v);
                        settings::apply(false);
                    }
                    dom::rm_cls(&ov, "open");
                    let ov_t = ov.clone();
                    dom::set_timeout(200, move || dom::remove(&ov_t));
                }
            });
            if let Some(x) = dom::qs_in(&ov, "[data-x]") {
                let close = close.clone();
                dom::on_click(&x, move |_| close());
            }
            let ov3 = ov.clone();
            let close2 = close.clone();
            dom::on_click(&ov, move |ev| {
                if dom::target_el(&ev).as_ref() == Some(&ov3) {
                    close2();
                }
            });
            for b in dom::qsa_in(&ov, "[data-prvar]") {
                let b2 = b.clone();
                let big = big.clone();
                dom::on_click(&b, move |_| {
                    if let Some(big) = &big {
                        pr_insert_var(big, &dom::data(&b2, "prvar"));
                    }
                });
            }
            if let Some(big) = big {
                dom::focus(&big);
                if let Some(t) = big.dyn_ref::<web_sys::HtmlTextAreaElement>() {
                    let len = t.value().len() as u32;
                    let _ = t.set_selection_range(len, len);
                }
            }
        });
    }

    // 从文件导入
    let file = dom::qs_in(host, "#pr-file");
    if let Some(btn) = dom::qs_in(host, "#pr-import") {
        let file = file.clone();
        dom::on_click0(&btn, move || {
            if let Some(file) = &file {
                if let Ok(f) = js_sys::Reflect::get(file, &JsValue::from_str("click")) {
                    if let Ok(f) = f.dyn_into::<js_sys::Function>() {
                        let _ = f.call0(file);
                    }
                }
            }
        });
    }
    if let Some(file) = file.clone() {
        let file2 = file.clone();
        let host = host.clone();
        dom::on_event(&file, "change", move |_| {
            let file = file2.clone();
            let host = host.clone();
            api::spawn(async move {
                let Some(text) = read_file_text(&file).await else { return };
                let ta = dom::qs_in(&host, "#pr-ta");
                let cur = ta.as_ref().map(|t| dom::val(t)).unwrap_or_default();
                let merged = if cur.is_empty() {
                    text.clone()
                } else {
                    format!("{}\n\n{}", cur.trim_end_matches(|c: char| c.is_whitespace()), text)
                };
                if let Some(ta) = &ta {
                    dom::set_val(ta, &merged);
                }
                settings::set_s(|st| st.system_prompt = merged);
                settings::apply(false);
                ui_kit::toast(&i18n::t("pr_import_ok").replace("{n}", &text.len().to_string()));
                let _ = js_sys::Reflect::set(&file, &JsValue::from_str("value"), &JsValue::NULL);
            });
        });
    }

    // 原文级覆盖
    if let Some(raw) = dom::qs_in(host, "#pr-raw") {
        dom::on_input(&raw, |v| {
            settings::set_s(|st| st.system_prompt_raw = v);
            settings::apply(false);
        });
    }
    if let Some(btn) = dom::qs_in(host, "#pr-clear") {
        let raw = dom::qs_in(host, "#pr-raw");
        dom::on_click(&btn, move |_| {
            if let Some(raw) = &raw {
                dom::set_val(raw, "");
            }
            settings::set_s(|st| st.system_prompt_raw = String::new());
            settings::apply(false);
            ui_kit::toast(&i18n::t("pr_raw_clear"));
        });
    }

    // 预览：向服务端要「下一轮真正会发出去的 system」（变量替换与注入合并都在 Rust 侧）。
    let prev_btn = dom::qs_in(host, "#pr-prev-btn");
    let prev_box = dom::qs_in(host, "#pr-prev");
    if let Some(btn) = prev_btn.clone() {
        let prev_box = prev_box.clone();
        dom::on_click(&btn, move |_| {
            if let Some(b) = &prev_btn {
                dom::set_disabled(b, true);
            }
            let prev_box = prev_box.clone();
            let prev_btn_a = prev_btn.clone();
            api::spawn(async move {
                // 先 flush：apply() 有 300ms 防抖，改完立刻点预览会让后端读到旧配置。
                settings::flush_settings();
                let sid = match state::conv() {
                    Some(c) => {
                        let id = vstr(&c, "id");
                        if id.is_empty() { "preview".to_string() } else { id }
                    }
                    None => "preview".to_string(),
                };
                let url = format!(
                    "/sessions/{}/prompt",
                    js_sys::encode_uri_component(&sid).as_string().unwrap_or_default()
                );
                match api::get(&url).await {
                    Ok(r) => {
                        if let Some(boxx) = &prev_box {
                            dom::set_hidden(boxx, false);
                            let sys = vstr(&r, "system");
                            let text = if sys.is_empty() {
                                i18n::t("pr_preview_empty")
                            } else {
                                sys
                            };
                            dom::text(boxx, &text);
                        }
                    }
                    Err(e) => {
                        if let Some(boxx) = &prev_box {
                            dom::set_hidden(boxx, false);
                            dom::text(boxx, &format!("{}：{}", i18n::t("pr_preview_err"), e));
                        }
                    }
                }
                if let Some(b) = &prev_btn_a {
                    dom::set_disabled(b, false);
                }
            });
        });
    }

    // 三项文本设置
    let bind = |sel: &str, field: &str| {
        let Some(el) = dom::qs_in(host, sel) else { return };
        let field = field.to_string();
        dom::on_input(&el, move |v| match field.as_str() {
            "userNickname" => settings::set_s(|st| st.user_nickname = v),
            "assistantName" => settings::set_s(|st| st.assistant_name = v),
            "locale" => settings::set_s(|st| st.locale = v),
            _ => {}
        });
    };
    bind("#pr-nick", "userNickname");
    bind("#pr-char", "assistantName");
    bind("#pr-loc", "locale");

    // 独立对话开关
    if let Some(ind) = dom::qs_in(host, "#pr-indep") {
        let ind_c = ind.clone();
        dom::on_click(&ind, move |_| {
            let next = !settings::s().independent_prompt;
            settings::set_s(|st| st.independent_prompt = next);
            dom::cls(&ind_c, "on", next);
            settings::apply(false);
            ui_kit::toast(&i18n::t("pr_indep"));
        });
    }
}

/// 生成注入记录 id。
fn gen_id() -> String {
    let rand = js_sys::Math::random().to_string();
    let tail = rand.split('.').nth(1).unwrap_or("");
    let tail: String = tail.chars().take(5).collect();
    format!("inj-{}-{}", dom::now_ms() as i64, tail)
}

/// 提示词注入页：列表 + 底部胶囊按钮。
pub fn render_inj_page(host: &El) {
    let list = settings::s().injections;
    let rows: String = list
        .iter()
        .enumerate()
        .map(|(i, x)| {
            let pos = vstr(x, "position");
            let pos_key = if pos.is_empty() { "after_system".to_string() } else { pos };
            let role = vstr(x, "role");
            let role_key = if role == "assistant" { "assistant" } else { "user" };
            let enabled = vbool(x, "enabled", true);
            let name = vstr(x, "name");
            let name = if name.is_empty() { "未命名".to_string() } else { name };
            let depth = vnum(x, "inject_depth", 4.0) as i64;
            let priority = vnum(x, "priority", 0.0) as i64;
            let pos_label = i18n::t(&format!("inj_pos_{}", pos_key));
            let role_label = i18n::t(&format!("inj_role_{}", role_key));
            let depth_span = if pos_key == "at_depth" {
                format!("<span>D{}</span>", depth)
            } else {
                String::new()
            };
            let role_span = if pos_key != "before_system" && pos_key != "after_system" {
                format!("<span>{}</span>", util::esc(&role_label))
            } else {
                String::new()
            };
            let off_span = if enabled {
                String::new()
            } else {
                let label = if i18n::t("inj_enabled") == "启用" { "已停用" } else { "off" };
                format!("<span>{}</span>", util::esc(label))
            };
            format!(
                "<div class=\"injrow{off}\" data-inj=\"{i}\"><div class=\"meta\"><div class=\"nm\">{name}</div>",
                off = if enabled { "" } else { " off" },
                i = i,
                name = util::esc(&name),
            ) + &format!(
                "<div class=\"sub\"><span>{pos}</span>{depth}{role}<span>P{pri}</span>{off_span}</div></div>",
                pos = util::esc(&pos_label),
                depth = depth_span,
                role = role_span,
                pri = priority,
                off_span = off_span,
            ) + &format!(
                "<div class=\"injacts\"><button class=\"ib\" data-inj-ed title=\"{edit}\">{ic_edit}</button>",
                edit = util::esc(&i18n::t("auto_edit_btn")),
                ic_edit = icons::ic("edit"),
            ) + &format!(
                "<button class=\"ib danger\" data-inj-del title=\"{del}\">{ic_trash}</button></div></div>",
                del = util::esc(&i18n::t("auto_delete")),
                ic_trash = icons::ic("trash"),
            )
        })
        .collect();

    let count = list.len();
    let body = if count > 0 {
        format!("<div id=\"inj-list\">{rows}</div>")
    } else {
        format!(
            "<div class=\"injempty\"><div class=\"big\">{wand}</div><b>{empty}</b><p>{empty_h}</p></div>",
            wand = icons::ic("wand"),
            empty = util::esc(&i18n::t("inj_empty")),
            empty_h = util::esc(&i18n::t("inj_empty_h")),
        )
    };
    let desc = if count > 0 {
        i18n::t("inj_count").replace("{n}", &count.to_string())
    } else {
        String::new()
    };
    let head = sp_head(&i18n::t("s_inj"), &desc, "");
    dom::html(
        host,
        &format!(
            "<div class=\"injpg\" style=\"{pad}\">{head}{body}<div class=\"injfootwrap\"><div class=\"injfoot\">\
            <button class=\"ib\" id=\"inj-import\" type=\"button\" title=\"{import}\">{ic_dl}</button>\
            <button class=\"go\" id=\"inj-add\" type=\"button\">{ic_plus}{add}</button></div></div>\
            <input type=\"file\" id=\"inj-file\" accept=\".json\" hidden></div>",
            pad = SP_PAD,
            head = head,
            body = body,
            import = util::esc(&i18n::t("pr_import")),
            ic_dl = icons::ic("dl"),
            ic_plus = icons::ic("plus"),
            add = util::esc(&i18n::t("inj_add")),
        ),
    );

    if let Some(btn) = dom::qs_in(host, "#inj-add") {
        dom::on_click(&btn, move |_| inj_open(-1));
    }

    for b in dom::qsa_in(host, "[data-inj-ed]") {
        let b2 = b.clone();
        dom::on_click(&b, move |ev| {
            dom::stop(&ev);
            let idx = dom::closest(&b2, "[data-inj]")
                .map(|p| dom::data(&p, "inj"))
                .and_then(|v| v.parse::<i32>().ok())
                .unwrap_or(-1);
            inj_open(idx);
        });
    }

    for b in dom::qsa_in(host, "[data-inj-del]") {
        let b2 = b.clone();
        dom::on_click(&b, move |ev| {
            dom::stop(&ev);
            let idx = dom::closest(&b2, "[data-inj]")
                .map(|p| dom::data(&p, "inj"))
                .and_then(|v| v.parse::<usize>().ok());
            let Some(idx) = idx else { return };
            ui_kit::confirm_box(&i18n::t("inj_del_ask"), move |ok| {
                if !ok {
                    return;
                }
                let mut cur = settings::s().injections;
                if idx < cur.len() {
                    cur.remove(idx);
                }
                settings::set_s(|st| st.injections = cur);
                settings::apply(false);
                crate::pages_misc::panel();
            });
        });
    }

    // 导入 JSON：接受单个对象或数组，字段名兼容 camelCase 与 snake_case。
    let file = dom::qs_in(host, "#inj-file");
    if let Some(btn) = dom::qs_in(host, "#inj-import") {
        let file = file.clone();
        dom::on_click0(&btn, move || {
            if let Some(file) = &file {
                if let Ok(f) = js_sys::Reflect::get(file, &JsValue::from_str("click")) {
                    if let Ok(f) = f.dyn_into::<js_sys::Function>() {
                        let _ = f.call0(file);
                    }
                }
            }
        });
    }
    if let Some(file) = file.clone() {
        let file2 = file.clone();
        dom::on_event(&file, "change", move |_| {
            let file = file2.clone();
            api::spawn(async move {
                let Some(text) = read_file_text(&file).await else { return };
                let parsed = util::parse_json(&text);
                let arr: Vec<Value> = if parsed.is_array() {
                    parsed.as_array().cloned().unwrap_or_default()
                } else {
                    vec![parsed]
                };
                let norm: Vec<Value> = arr
                    .iter()
                    .map(|x| {
                        let id = vstr(x, "id");
                        let id = if id.is_empty() { gen_id() } else { id };
                        let name = vstr(x, "name");
                        let name = if name.is_empty() { "导入的注入".to_string() } else { name };
                        let enabled = vbool(x, "enabled", true);
                        let priority = vnum(x, "priority", 0.0) as i64;
                        let pos = vstr(x, "position");
                        let position = if INJ_POSITIONS.contains(&pos.as_str()) {
                            pos
                        } else {
                            "after_system".to_string()
                        };
                        let content = vstr(x, "content");
                        let depth = x
                            .get("inject_depth")
                            .and_then(|v| v.as_f64())
                            .or_else(|| x.get("injectDepth").and_then(|v| v.as_f64()))
                            .unwrap_or(4.0) as i64;
                        let role = vstr(x, "role");
                        let role = if role == "assistant" { "assistant" } else { "user" };
                        json!({
                            "id": id,
                            "name": name,
                            "enabled": enabled,
                            "priority": priority,
                            "position": position,
                            "content": content,
                            "inject_depth": depth,
                            "role": role,
                        })
                    })
                    .collect();
                let mut cur = settings::s().injections;
                cur.extend(norm.iter().cloned());
                settings::set_s(|st| st.injections = cur);
                settings::apply(false);
                crate::pages_misc::panel();
                ui_kit::toast(&i18n::t("pr_import_ok").replace("{n}", &norm.len().to_string()));
                let _ = js_sys::Reflect::set(&file, &JsValue::from_str("value"), &JsValue::NULL);
            });
        });
    }
}

/// 注入编辑弹窗。idx < 0 表示新建。
pub fn inj_open(idx: i32) {
    let Some(wrap) = dom::by_id("injm") else { return };
    let list = settings::s().injections;
    let is_new = idx < 0;
    let cur: Value = if is_new {
        json!({
            "id": "", "name": "", "enabled": true, "priority": 0,
            "position": "after_system", "content": "", "inject_depth": 4, "role": "user",
        })
    } else {
        match list.get(idx as usize) {
            Some(v) => v.clone(),
            None => return,
        }
    };

    let title = i18n::t(if is_new { "inj_new" } else { "inj_edit" });
    if let Some(t) = dom::qs_in(&wrap, "#injm-title") {
        dom::text(&t, &title);
    }

    let cur_pos = vstr(&cur, "position");
    let cur_pos = if cur_pos.is_empty() { "after_system".to_string() } else { cur_pos };
    let pos_opts: String = INJ_POSITIONS
        .iter()
        .map(|p| {
            let sel = if cur_pos == *p { " selected" } else { "" };
            format!(
                "<option value=\"{p}\"{sel}>{label}</option>",
                p = p,
                sel = sel,
                label = util::esc(&i18n::t(&format!("inj_pos_{}", p)))
            )
        })
        .collect();
    let cur_role = vstr(&cur, "role");
    let cur_enabled = vbool(&cur, "enabled", true);
    let prio = vnum(&cur, "priority", 0.0) as i64;
    let depth = vnum(&cur, "inject_depth", 4.0) as i64;
    let cur_name = vstr(&cur, "name");
    let cur_content = vstr(&cur, "content");

    let fields = format!(
        concat!(
            "<div class=\"injm-row\"><label>{name}</label>",
            "<input type=\"text\" id=\"injm-name\" value=\"{name_v}\" placeholder=\"{name_ph}\" spellcheck=\"false\"></div>",
            "<div class=\"injm-row\"><label>{enabled}</label>",
            "<div><button type=\"button\" class=\"injm-sw{on}\" id=\"injm-en\"></button></div></div>",
            "<div class=\"injm-row with-hint\"><label>{prio}</label>",
            "<input type=\"number\" id=\"injm-prio\" value=\"{prio_v}\" step=\"1\">",
            "<span class=\"injm-hint\">{prio_h}</span></div>",
            "<div class=\"injm-row with-hint\"><label>{position}</label>",
            "<select id=\"injm-pos\">{pos_opts}</select>",
            "<span class=\"injm-hint\" id=\"injm-poshint\"></span></div>",
            "<div class=\"injm-row with-hint\" id=\"injm-depthrow\"><label>{depth}</label>",
            "<input type=\"number\" id=\"injm-depth\" value=\"{depth_v}\" min=\"1\" step=\"1\">",
            "<span class=\"injm-hint\">{depth_h}</span></div>",
            "<div class=\"injm-row\" id=\"injm-rolerow\"><label>{role}</label>",
            "<select id=\"injm-role\">",
            "<option value=\"user\"{u_sel}>{role_user}</option>",
            "<option value=\"assistant\"{a_sel}>{role_assistant}</option>",
            "</select></div>",
            "<p class=\"injm-lbl\">{content}</p>",
            "<textarea class=\"injm-ta\" id=\"injm-content\" spellcheck=\"false\" placeholder=\"{content_ph}\">{content_v}</textarea>",
        ),
        name = util::esc(&i18n::t("inj_name")),
        name_v = util::esc(&cur_name),
        name_ph = util::esc(&i18n::t("inj_name_ph")),
        enabled = util::esc(&i18n::t("inj_enabled")),
        on = if cur_enabled { " on" } else { "" },
        prio = util::esc(&i18n::t("inj_priority")),
        prio_v = prio,
        prio_h = util::esc(&i18n::t("inj_priority_h")),
        position = util::esc(&i18n::t("inj_position")),
        pos_opts = pos_opts,
        depth = util::esc(&i18n::t("inj_depth")),
        depth_v = depth,
        depth_h = util::esc(&i18n::t("inj_depth_h")),
        role = util::esc(&i18n::t("inj_role")),
        u_sel = if cur_role != "assistant" { " selected" } else { "" },
        role_user = util::esc(&i18n::t("inj_role_user")),
        a_sel = if cur_role == "assistant" { " selected" } else { "" },
        role_assistant = util::esc(&i18n::t("inj_role_assistant")),
        content = util::esc(&i18n::t("inj_content")),
        content_ph = util::esc(&i18n::t("inj_content_ph")),
        content_v = util::esc(&cur_content),
    );
    if let Some(f) = dom::qs_in(&wrap, "#injm-fields") {
        dom::html(&f, &fields);
    }

    let q = |id: &str| dom::qs_in(&wrap, &format!("#{}", id));
    let pos_sel = q("injm-pos");
    let depth_row = q("injm-depthrow");
    let role_row = q("injm-rolerow");
    let pos_hint_el = q("injm-poshint");

    let sync_pos = {
        let pos_sel = pos_sel.clone();
        let depth_row = depth_row.clone();
        let role_row = role_row.clone();
        let pos_hint_el = pos_hint_el.clone();
        move || {
            let p = pos_sel.as_ref().map(|e| dom::val(e)).unwrap_or_default();
            // 深度只在 at_depth 有意义；role 对 system 两种位置也没意义。
            if let Some(d) = &depth_row {
                dom::set_hidden(d, p != "at_depth");
            }
            if let Some(r) = &role_row {
                dom::set_hidden(r, p == "before_system" || p == "after_system");
            }
            if let Some(h) = &pos_hint_el {
                dom::text(h, &pos_hint(&p));
            }
        }
    };
    if let Some(p) = &pos_sel {
        let sp = sync_pos.clone();
        dom::on_change(p, move |_| sp());
    }
    sync_pos();

    if let Some(en) = q("injm-en") {
        let en2 = en.clone();
        dom::on_click(&en, move |_| {
            let on = !dom::has_cls(&en2, "on");
            dom::cls(&en2, "on", on);
        });
    }

    let prev_focus = dom::active_element();
    let on_key: std::rc::Rc<std::cell::RefCell<Option<Closure<dyn Fn(web_sys::KeyboardEvent)>>>> =
        std::rc::Rc::new(std::cell::RefCell::new(None));
    let finished = std::rc::Rc::new(std::cell::RefCell::new(false));
    let do_finish: std::rc::Rc<dyn Fn()> = std::rc::Rc::new({
        let wrap = wrap.clone();
        let prev_focus = prev_focus.clone();
        let on_key = on_key.clone();
        let finished = finished.clone();
        move || {
            if finished.replace(true) {
                return;
            }
            dom::rm_cls(&wrap, "open");
            dom::body_cls("modal-open", false);
            if let Some(k) = on_key.borrow_mut().take() {
                let _ = dom::doc_off("keydown", k.as_ref());
            }
            if let Some(pf) = &prev_focus {
                if pf.is_connected() {
                    dom::focus(pf);
                }
            }
        }
    });

    let key = {
        let do_finish = do_finish.clone();
        Closure::new(move |e: web_sys::KeyboardEvent| {
            if e.key() == "Escape" {
                e.stop_propagation();
                // do_finish 会 take/drop 当前正在执行的 key 闭包，延后一拍再关闭。
                let df = do_finish.clone();
                dom::set_timeout(0, move || df());
            }
        })
    };
    let _ = dom::doc().add_event_listener_with_callback_and_bool(
        "keydown",
        key.as_ref().unchecked_ref(),
        true,
    );
    *on_key.borrow_mut() = Some(key);

    {
        let wrap2 = wrap.clone();
        let do_finish = do_finish.clone();
        dom::on_click(&wrap, move |ev| {
            if dom::target_el(&ev).as_ref() == Some(&wrap2) {
                do_finish();
            }
        });
    }
    if let Some(x) = q("injm-x") {
        let do_finish = do_finish.clone();
        dom::on_click(&x, move |_| do_finish());
    }
    if let Some(b) = dom::qs_in(&wrap, "#injm-cancel") {
        dom::text(&b, &i18n::t("auto_cancel"));
        let do_finish = do_finish.clone();
        dom::on_click(&b, move |_| do_finish());
    }
    if let Some(b) = dom::qs_in(&wrap, "#injm-save") {
        dom::text(&b, &i18n::t("auto_save"));
    }

    if let Some(btn) = dom::qs_in(&wrap, "#injm-save") {
        let wrap = wrap.clone();
        let do_finish = do_finish.clone();
        let cur_id = vstr(&cur, "id");
        dom::on_click(&btn, move |_| {
            let name = dom::val(&q_el(&wrap, "injm-name")).trim().to_string();
            let content = dom::val(&q_el(&wrap, "injm-content"));
            if name.is_empty() {
                ui_kit::toast(&i18n::t("inj_err_name"));
                if let Some(n) = dom::qs_in(&wrap, "#injm-name") {
                    dom::focus(&n);
                }
                return;
            }
            if content.trim().is_empty() {
                ui_kit::toast(&i18n::t("inj_err_content"));
                if let Some(n) = dom::qs_in(&wrap, "#injm-content") {
                    dom::focus(&n);
                }
                return;
            }
            let en = dom::qs_in(&wrap, "#injm-en");
            let enabled = en.as_ref().map(|e| dom::has_cls(e, "on")).unwrap_or(false);
            let prio = dom::val(&q_el(&wrap, "injm-prio")).parse::<i64>().unwrap_or(0);
            let pos = dom::val(&q_el(&wrap, "injm-pos"));
            let depth = dom::val(&q_el(&wrap, "injm-depth"))
                .parse::<i64>()
                .unwrap_or(4)
                .max(1);
            let role = dom::val(&q_el(&wrap, "injm-role"));
            let role = if role == "assistant" { "assistant" } else { "user" };
            let rec = json!({
                "id": if cur_id.is_empty() { gen_id() } else { cur_id.clone() },
                "name": name,
                "enabled": enabled,
                "priority": prio,
                "position": pos,
                "content": content,
                "inject_depth": depth,
                "role": role,
            });
            let mut cur = settings::s().injections;
            let idx_u = idx as usize;
            if is_new {
                cur.push(rec);
            } else if idx_u < cur.len() {
                cur[idx_u] = rec;
            }
            settings::set_s(|st| st.injections = cur);
            settings::apply(false);
            ui_kit::toast(&i18n::t(if is_new { "inj_created" } else { "inj_saved" }));
            do_finish();
            // 设置页里必须用 panel() 重绘，不能用 go()（那是主界面路由）。
            crate::pages_misc::panel();
        });
    }

    dom::body_cls("modal-open", true);
    dom::add_cls(&wrap, "open");
    dom::set_timeout(60, || {
        if let Some(n) = dom::by_id("injm-name") {
            dom::focus(&n);
        }
    });
}

fn q_el(wrap: &El, id: &str) -> El {
    dom::qs_in(wrap, &format!("#{}", id)).unwrap_or_else(|| dom::by_id_or("injm"))
}

/// 归档页：标题 + 搜索框 + 列表。
pub fn render_archive_page(host: &El) {
    let qval = arch_q();
    dom::html(
        host,
        &format!(
            "<div class=\"archpg\" style=\"{pad}\">{head}<div id=\"arch-list\"></div></div>",
            pad = SP_PAD,
            head = sp_head(
                &i18n::t("s_arch"),
                &i18n::t("arch_desc"),
                &format!(
                    "<input class=\"tk-search\" id=\"arch-q\" type=\"search\" placeholder=\"{ph}\" value=\"{v}\" aria-label=\"{ph}\">",
                    ph = util::esc(&i18n::t("arch_search")),
                    v = util::esc(&qval),
                ),
            ),
        ),
    );
    arch_draw();

    if let Some(q) = dom::qs_in(host, "#arch-q") {
        dom::on_input(&q, |v| {
            set_arch_q(v);
            arch_draw();
        });
    }

    dom::on_click(host, |ev| {
        if let Some(un) = dom::target_el(&ev).and_then(|t| dom::closest(&t, "[data-arch-un]")) {
            let id = dom::data(&un, "arch-un");
            api::spawn(async move {
                match api::post(&format!("/sessions/{}/unarchive", id), json!({})).await {
                    Ok(_) => {
                        ui_kit::toast(&i18n::t("unarch_done"));
                        crate::sidebar::load_sessions(true).await;
                        arch_draw();
                    }
                    Err(e) => ui_kit::toast(&e),
                }
            });
            return;
        }
        if let Some(del) = dom::target_el(&ev).and_then(|t| dom::closest(&t, "[data-arch-del]")) {
            let id = dom::data(&del, "arch-del");
            let conv = state::convs().into_iter().find(|c| vstr(c, "id") == id);
            let label = conv.as_ref().map(|c| vstr(c, "t")).unwrap_or_else(|| id.clone());
            ui_kit::confirm_box(
                &format!("{}：{}？", i18n::t("cm_delete"), util::esc(&label)),
                move |ok| {
                    if !ok {
                        return;
                    }
                    let id = id.clone();
                    api::spawn(async move {
                        match api::delete(&format!("/sessions/{}", id)).await {
                            Ok(_) => {
                                ui_kit::toast(&i18n::t("arch_deleted"));
                                let mut convs = state::convs();
                                convs.retain(|c| vstr(c, "id") != id);
                                state::set_convs(convs);
                                crate::sidebar::render_sidebar();
                                arch_draw();
                            }
                            Err(e) => ui_kit::toast(&e),
                        }
                    });
                },
            );
            return;
        }
        if let Some(open) = dom::target_el(&ev).and_then(|t| dom::closest(&t, "[data-arch-open]")) {
            let id = dom::data(&open, "arch-open");
            crate::models_page::close_set();
            api::spawn(async move {
                let _ = crate::session::open_session(&id, None).await;
            });
        }
    });
}

/// 归档列表渲染：按 archQ 过滤 CONVS 中的已归档会话。
pub fn arch_draw() {
    let Some(list) = dom::by_id("arch-list") else { return };
    let q = arch_q().trim().to_lowercase();
    let all: Vec<Value> = state::convs().into_iter().filter(|c| vbool(c, "arch", false)).collect();
    let vis: Vec<Value> = if q.is_empty() {
        all.clone()
    } else {
        all.iter()
            .filter(|c| vstr(c, "t").to_lowercase().contains(&q))
            .cloned()
            .collect()
    };
    if all.is_empty() {
        dom::html(&list, &format!("<div class=\"pempty\">{}</div>", util::esc(&i18n::t("arch_none"))));
        return;
    }
    if vis.is_empty() {
        dom::html(
            &list,
            &format!("<div class=\"pempty\">{}</div>", util::esc(&i18n::t("auto_empty_nomatch"))),
        );
        return;
    }
    let rows: String = vis
        .iter()
        .map(|c| {
            let id = vstr(c, "id");
            let t = vstr(c, "t");
            let t = if t.is_empty() { id.clone() } else { t };
            let ts = vnum(c, "ts", 0.0);
            format!(
                "<div class=\"archrow\" data-id=\"{id}\"><button class=\"archopen\" data-arch-open=\"{id}\" title=\"{open}\">{ic_chat}<span>{t}</span></button>",
                id = util::esc(&id),
                open = util::esc(&i18n::t("arch_open")),
                ic_chat = icons::ic("chat"),
                t = util::esc(&t),
            ) + &format!(
                "<span class=\"archmeta\">{ago}</span><span class=\"archacts\">",
                ago = util::esc(&crate::sidebar::fmt_ago(ts)),
            ) + &format!(
                "<button class=\"btn\" data-arch-un=\"{id}\">{un}</button>",
                id = util::esc(&id),
                un = util::esc(&i18n::t("cm_unarchive")),
            ) + &format!(
                "<button class=\"btn danger\" data-arch-del=\"{id}\">{del}</button>",
                id = util::esc(&id),
                del = util::esc(&i18n::t("cm_delete")),
            ) + "</span></div>"
        })
        .collect();
    let foot = i18n::t("arch_count").replace("{n}", &all.len().to_string());
    dom::html(&list, &format!("{rows}<div class=\"archft\">{foot}</div>", foot = util::esc(&foot)));
}

/// 模块初始化（旧 JS 顶层无事件接线，常量与 archQ 已由 gcell 提供初值）。
pub fn init() {}
