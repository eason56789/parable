//! Port of legacy-js.txt 18816–19166: 右上角悬浮窗（dock 后台任务面板）。
//! 收起态是三枚胶囊（智能体 / 终端 / 目标阶段，各自带计数），展开态分
//! 「后台智能体 / 后台终端 / 目标与阶段」三块。数据来自：
//! - `/api/agents?session=` + `subagent.start|end` 事件
//! - `/api/term/list|start|kill|clear` + `term.start|end` + `tool.progress` 增量
//! - `/api/sessions/{id}/goal` + `goal` 事件；任务阶段取最近一次 todo_write 的
//!   display.todos（只认最新的那份）。

use crate::api;
use crate::dom::{self, El};
use crate::i18n;
use crate::state;
use crate::ui_kit;
use crate::util::{esc, vget, vnum, vstr, varr};
use serde_json::{json, Value};
use wasm_bindgen::closure::Closure;
use wasm_bindgen::JsCast;
use web_sys::Event;

// ------------------------------------------------------------------ legacy DK state

crate::gcell!(dk_tab: Option<String> = None);          // null = 收起
crate::gcell!(dk_agents: Vec<Value> = Vec::new());
crate::gcell!(dk_terms: Vec<Value> = Vec::new());
crate::gcell!(dk_goal: Option<Value> = None);
crate::gcell!(dk_todos: Vec<Value> = Vec::new());
crate::gcell!(dk_phase: String = "idle".to_string());
crate::gcell!(dk_tool: String = String::new());
crate::gcell!(dk_timer: i32 = 0);
crate::gcell!(dk_draft: String = String::new());
crate::gcell!(dk_at: f64 = 0.0);

// ------------------------------------------------------------------ legacy helpers

/// 取第一个非空字符串字段（等价 JS `a.name || a.id || ''`）。
fn pick(v: &Value, keys: &[&str]) -> String {
    for k in keys {
        let s = vstr(v, k);
        if !s.is_empty() {
            return s;
        }
    }
    String::new()
}

/// `dkRunning(s)` — 状态是否仍在跑。
pub fn dk_running(s: &str) -> bool {
    let s = s.to_lowercase();
    s.contains("run") || s.contains("work") || s == "pending" || s == "starting"
}

/// `dkCount()` — 刷新三枚胶囊上的计数与 live 高亮。
pub fn dk_count() {
    let agents = dk_agents();
    let terms = dk_terms();
    let todos = dk_todos();

    let run_ag = agents
        .iter()
        .filter(|a| dk_running(&vstr(a, "status")))
        .count();
    let run_tm = terms
        .iter()
        .filter(|x| vstr(x, "status") == "running")
        .count();
    let done = todos
        .iter()
        .filter(|x| vstr(x, "status") == "completed")
        .count();

    if let Some(el) = dom::by_id("dk-ag") {
        dom::text(&el, &agents.len().to_string());
        if let Some(p) = dom::parent(&el) {
            dom::cls(&p, "live", run_ag > 0);
        }
    }
    if let Some(el) = dom::by_id("dk-tm") {
        dom::text(&el, &terms.len().to_string());
        if let Some(p) = dom::parent(&el) {
            dom::cls(&p, "live", run_tm > 0);
        }
    }
    if let Some(el) = dom::by_id("dk-gl") {
        let gl_text = if !todos.is_empty() {
            format!("{}/{}", done, todos.len())
        } else {
            dk_goal()
                .as_ref()
                .map(|g| vnum(g, "rounds", 0.0).to_string())
                .unwrap_or_else(|| "0".to_string())
        };
        dom::text(&el, &gl_text);
        let live = dk_goal()
            .as_ref()
            .map(|g| vstr(g, "status") == "active")
            .unwrap_or(false);
        if let Some(p) = dom::parent(&el) {
            dom::cls(&p, "live", live);
        }
    }
}

/// `dkSoon()` — 400ms 防抖：事件来得太密就排队一次 460ms 后的刷新。
fn dk_soon() {
    let now = dom::now_ms();
    if now - dk_at() < 400.0 {
        if dk_timer() == 0 {
            let id = dom::set_timeout(460, || {
                set_dk_timer(0);
                api::spawn(async { dk_load().await });
            });
            set_dk_timer(id);
        }
        return;
    }
    set_dk_at(now);
    let t = dk_timer();
    if t != 0 {
        dom::clear_timeout(t);
    }
    set_dk_timer(0);
    api::spawn(async { dk_load().await });
}

/// `dkLoad()` — 拉取智能体 / 终端 / 目标快照；后端暂时不可达时保留上一次快照，不闪空。
pub async fn dk_load() {
    let sid = state::conv_id();
    if !sid.is_empty() {
        if let Ok(a) = api::get(&format!(
            "/agents?session={}",
            js_sys::encode_uri_component(&sid)
        ))
        .await
        {
            set_dk_agents(varr(&a, "agents"));
        }
        if let Ok(g) = api::get(&format!("/sessions/{}/goal", sid)).await {
            let goal = vget(&g, "goal");
            set_dk_goal(if goal.is_null() { None } else { Some(goal) });
        }
    } else {
        set_dk_agents(Vec::new());
        set_dk_goal(None);
    }
    if let Ok(tm) = api::get("/term/list").await {
        set_dk_terms(varr(&tm, "jobs"));
    }
    dk_count();
    if dk_tab().is_some() {
        dk_render();
    }
}

/// `dkPhaseLabel()` — 阶段文案（tool 阶段带上工具名）。
fn dk_phase_label() -> String {
    let k = if dk_phase() == "tool" {
        if dk_tool().is_empty() {
            "tool".to_string()
        } else {
            dk_tool()
        }
    } else {
        dk_phase()
    };
    i18n::t(&format!("dk_{}", k))
}

/// `dkRow(cls)` — 一行条目容器。
fn dk_row(cls: Option<&str>) -> El {
    let d = dom::create("div");
    dom::attr(&d, "class", cls.unwrap_or("drow"));
    d
}

/// `dkEmpty(msg)` — 空态占位行。
fn dk_empty(msg: &str) -> El {
    let d = dom::create("div");
    dom::attr(&d, "class", "dempty");
    dom::text(&d, msg);
    d
}

// ------------------------------------------------------------------ render

/// `dkRender()` — 重建展开面板内容。
pub fn dk_render() {
    let body = match dom::by_id("dk-body") {
        Some(b) => b,
        None => return,
    };
    let tab = match dk_tab() {
        Some(t) => t,
        None => return,
    };
    dom::text(
        &dom::by_id_or("dk-title"),
        &i18n::t(&format!("dk_{}", tab)),
    );
    dom::html(&body, "");
    let sid = state::conv_id();

    if tab == "agents" {
        if sid.is_empty() {
            dom::append(&body, &dk_empty(&i18n::t("dk_none_session")));
            return;
        }
        let agents = dk_agents();
        if agents.is_empty() {
            dom::append(&body, &dk_empty(&i18n::t("dk_none_agents")));
            return;
        }
        for a in &agents {
            let row = dk_row(Some("drow dag"));
            dom::attr(&row, "title", &i18n::t("sp_agent_h"));
            let a_clone = a.clone();
            dom::on_click(&row, move |_ev: Event| {
                crate::sp_agent::open_agent_chat(&a_clone);
            });

            let head = dom::create("div");
            dom::attr(&head, "class", "dt");
            let nm = dom::create("span");
            dom::attr(&nm, "class", "dn");
            dom::text(&nm, &pick(a, &["name", "id"]));
            let st = dom::create("span");
            dom::attr(&st, "class", "dm");
            dom::text(&st, &vstr(a, "status"));
            dom::append(&head, &nm);
            dom::append(&head, &st);

            let sub = dom::create("div");
            dom::attr(&sub, "class", "dsub");
            dom::text(&sub, &pick(a, &["label", "task"]));
            dom::append(&row, &head);
            dom::append(&row, &sub);

            if dk_running(&vstr(a, "status")) {
                let act = dom::create("div");
                dom::attr(&act, "class", "dact");
                let b = dom::create("button");
                dom::text(&b, &i18n::t("dk_kill"));
                let a_id = vstr(a, "id");
                dom::on_click(&b, move |ev: Event| {
                    dom::stop(&ev);
                    let aid = a_id.clone();
                    api::spawn(async move {
                        let res = api::post(
                            &format!(
                                "/agents/{}/interrupt",
                                js_sys::encode_uri_component(&aid)
                            ),
                            json!({}),
                        )
                        .await;
                        match res {
                            Ok(_) => dk_load().await,
                            Err(e) => ui_kit::toast(&e),
                        }
                    });
                });
                dom::append(&act, &b);
                dom::append(&row, &act);
            }
            dom::append(&body, &row);
        }
        return;
    }

    if tab == "terms" {
        // 命令输入常驻顶部；重建后把草稿和焦点还回去，否则每 5 秒就被刷新打断。
        let bar = dom::create("div");
        dom::attr(&bar, "class", "dterm");
        let input = dom::create("input");
        input
            .set_attribute("placeholder", &i18n::t("dk_cmd"))
            .unwrap_or_default();
        dom::set_val(&input, &dk_draft());
        dom::on_input(&input, move |v: String| set_dk_draft(v));
        let input3 = input.clone();
        dom::on_keydown(&input, move |e: web_sys::KeyboardEvent| {
            dom::stop(&e);
            if dom::key_of(&e) == "Enter" {
                dom::prevent(&e);
                let inp = input3.clone();
                api::spawn(async move { dk_run_cmd(&inp).await });
            }
        });
        let run = dom::create("button");
        dom::text(&run, &i18n::t("dk_run"));
        let input4 = input.clone();
        dom::on_click(&run, move |_ev: Event| {
            let inp = input4.clone();
            api::spawn(async move { dk_run_cmd(&inp).await });
        });
        dom::append(&bar, &input);
        dom::append(&bar, &run);
        dom::append(&body, &bar);

        let terms = dk_terms();
        if terms.is_empty() {
            dom::append(&body, &dk_empty(&i18n::t("dk_none_terms")));
            return;
        }

        let head_row = dom::create("div");
        head_row
            .set_attribute("style", "display:flex;align-items:center;gap:6px;padding:2px")
            .unwrap_or_default();
        let cap = dom::create("span");
        dom::attr(&cap, "class", "dsec");
        cap.set_attribute("style", "padding:0;flex:1").unwrap_or_default();
        dom::text(&cap, &i18n::t("dk_terms"));
        let clr = dom::create("button");
        dom::text(&clr, &i18n::t("dk_clear"));
        clr.set_attribute(
            "style",
            "border:.5px solid var(--line);background:none;border-radius:7px;padding:2px 8px;font-size:11px;color:var(--fg2);cursor:pointer",
        )
        .unwrap_or_default();
        dom::on_click(&clr, move |_ev: Event| {
            api::spawn(async move {
                let res = api::post("/term/clear", json!({})).await;
                match res {
                    Ok(_) => dk_load().await,
                    Err(e) => ui_kit::toast(&e),
                }
            });
        });
        dom::append(&head_row, &cap);
        dom::append(&head_row, &clr);
        dom::append(&body, &head_row);

        for j in terms.iter().rev() {
            let row = dk_row(None);
            let head = dom::create("div");
            dom::attr(&head, "class", "dt");

            // 模型自己在后台起的命令与用户手敲的终端混在一张列表里：加个标签分开，
            // 免得用户以为「这台机器上凭空多了一条命令」。
            if vstr(j, "origin") == "agent" {
                let badge = dom::create("span");
                dom::attr(&badge, "class", "dm");
                dom::text(&badge, &i18n::t("dk_agent"));
                badge
                    .set_attribute("style", "color:var(--accent)")
                    .unwrap_or_default();
                dom::append(&head, &badge);
            }

            let cmd = dom::create("span");
            dom::attr(&cmd, "class", "dn");
            cmd.set_attribute("style", "font-family:var(--mono)").unwrap_or_default();
            dom::text(&cmd, &format!("$ {}", vstr(j, "command")));

            let st = dom::create("span");
            dom::attr(&st, "class", "dm");
            let status = vstr(j, "status");
            let exit = vget(j, "exit");
            let exit_txt = if exit.is_null() {
                String::new()
            } else {
                format!(" · {}", to_exit_str(&exit))
            };
            let st_text = if status == "running" {
                "● running".to_string()
            } else {
                format!("{}{}", status, exit_txt)
            };
            dom::text(&st, &st_text);
            if status == "running" {
                st.set_attribute("style", "color:var(--accent)").unwrap_or_default();
            }
            dom::append(&head, &cmd);
            dom::append(&head, &st);
            dom::append(&row, &head);

            // 后台任务的输出落盘在临时目录里：给个可点的路径，用户想细看/贴给模型都方便。
            let log_path = vstr(j, "log_path");
            if !log_path.is_empty() {
                let lp = dom::create("div");
                dom::attr(&lp, "class", "dsub");
                lp.set_attribute("style", "cursor:pointer;font-family:var(--mono)")
                    .unwrap_or_default();
                dom::attr(&lp, "title", &i18n::t("dk_copy_log"));
                dom::text(&lp, &format!("log: {}", log_path));
                let lp_path = log_path.clone();
                dom::on_click(&lp, move |_ev: Event| {
                    let _ = dom::copy_to_clipboard(&lp_path);
                    ui_kit::toast(&i18n::t("dk_copied"));
                });
                dom::append(&row, &lp);
            }

            if status == "running" && vstr(j, "origin") == "agent" {
                let wait = dom::create("div");
                dom::attr(&wait, "class", "dsub");
                dom::text(&wait, &i18n::t("dk_notify"));
                dom::append(&row, &wait);
            }

            let output = vstr(j, "output");
            if !output.trim().is_empty() {
                let out = dom::create("div");
                dom::attr(&out, "class", "dsub");
                let out_text = if output.chars().count() > 1600 {
                    let tail: String = output
                        .chars()
                        .rev()
                        .take(1600)
                        .collect::<String>()
                        .chars()
                        .rev()
                        .collect();
                    format!("…{}", tail)
                } else {
                    output.clone()
                };
                dom::text(&out, &out_text);
                dom::append(&row, &out);
            }

            if status == "running" {
                let act = dom::create("div");
                dom::attr(&act, "class", "dact");
                let b = dom::create("button");
                dom::text(&b, &i18n::t("dk_kill"));
                let jid = vstr(j, "id");
                dom::on_click(&b, move |_ev: Event| {
                    let jid = jid.clone();
                    api::spawn(async move {
                        let res = api::post("/term/kill", json!({ "id": jid })).await;
                        match res {
                            Ok(_) => dk_load().await,
                            Err(e) => ui_kit::toast(&e),
                        }
                    });
                });
                dom::append(&act, &b);
                dom::append(&row, &act);
            }
            dom::append(&body, &row);
        }
        return;
    }

    // goal — 目标与阶段
    let stage = dom::create("div");
    dom::attr(&stage, "class", "dstage");
    stage.set_inner_html(&format!(
        "<span>{}</span><b>{}</b>",
        esc(&i18n::t("dk_stage")),
        esc(&dk_phase_label())
    ));
    dom::append(&body, &stage);

    let goal = dk_goal();
    match goal {
        None => {
            dom::append(&body, &dk_empty(&i18n::t("dk_none_goal")));
        }
        Some(g) => {
            let row = dk_row(None);
            let g_el = dom::create("div");
            dom::attr(&g_el, "class", "dgoal");
            dom::text(&g_el, &vstr(&g, "objective"));
            let meta = dom::create("div");
            dom::attr(&meta, "class", "dmeta");
            let st_status = vstr(&g, "status");
            let st_key = format!(
                "dk_goal_{}",
                if st_status.is_empty() { "active" } else { st_status.as_str() }
            );
            let st = i18n::t(&st_key);
            let rounds = i18n::tf(
                "dk_round",
                &[
                    ("n", &vnum(&g, "rounds", 0.0).to_string()),
                    ("m", &vnum(&g, "max_rounds", 0.0).to_string()),
                ],
            );
            dom::text(&meta, &format!("{} · {}", st, rounds));
            dom::append(&row, &g_el);
            dom::append(&row, &meta);
            let last_reason = vstr(&g, "last_reason");
            if !last_reason.is_empty() {
                let why = dom::create("div");
                dom::attr(&why, "class", "dsub");
                dom::text(&why, &last_reason);
                dom::append(&row, &why);
            }
            dom::append(&body, &row);
        }
    }

    let todos = dk_todos();
    if !todos.is_empty() {
        let cap = dom::create("div");
        dom::attr(&cap, "class", "dsec");
        dom::text(&cap, &i18n::t("dk_tasks"));
        dom::append(&body, &cap);
        let list = dk_row(None);
        list.set_attribute("style", "gap:5px").unwrap_or_default();
        for x in &todos {
            let it = dom::create("div");
            dom::attr(&it, "class", "dtask");
            let box_el = dom::create("i");
            let done = vstr(x, "status") == "completed";
            let cls = if done {
                "done"
            } else if vstr(x, "status") == "in_progress" {
                "run"
            } else {
                ""
            };
            dom::attr(&box_el, "class", cls);
            dom::text(&box_el, if done { "✓" } else { "" });
            let tx = dom::create("span");
            if done {
                dom::attr(&tx, "class", "done");
            }
            dom::text(&tx, &vstr(x, "content"));
            dom::append(&it, &box_el);
            dom::append(&it, &tx);
            dom::append(&list, &it);
        }
        dom::append(&body, &list);
    }
}

/// `dkRunCmd(input)` — 把输入框里的命令交给后台终端。
async fn dk_run_cmd(input: &El) {
    let command = dom::val(input).trim().to_string();
    if command.is_empty() {
        return;
    }
    set_dk_draft(String::new());
    dom::set_val(input, "");
    if let Err(e) = api::post("/term/start", json!({ "command": command })).await {
        ui_kit::toast(&e);
    }
    dk_load().await;
}

/// `dkEvent(ev)` — 事件 → 悬浮窗。只更新状态与计数，面板重建有变化才做。
pub fn dk_event(ev: &Value) {
    let was = format!("{}|{}", dk_phase(), dk_tool());
    let et = vstr(ev, "type");
    match et.as_str() {
        "turn.start" | "reasoning.delta" => set_dk_phase("thinking".to_string()),
        "text.delta" => {
            set_dk_phase("writing".to_string());
            set_dk_tool(String::new());
        }
        "tool.call" => {
            set_dk_phase("tool".to_string());
            set_dk_tool(vstr(ev, "tool"));
        }
        "turn.end" => {
            set_dk_phase("idle".to_string());
            set_dk_tool(String::new());
        }
        "goal" | "subagent.start" | "subagent.end" | "term.start" | "term.end" => dk_soon(),
        "tool.result" => {
            let disp = vget(ev, "display");
            if vstr(&disp, "kind") == "todo" {
                set_dk_todos(varr(&disp, "todos"));
            }
        }
        "tool.progress" => {
            let cid = vstr(ev, "callId");
            if !cid.is_empty() {
                let chunk = vstr(ev, "chunk");
                let mut terms = dk_terms();
                let mut hit = false;
                for j in terms.iter_mut() {
                    if vstr(j, "call_id") == cid {
                        let cur = vstr(j, "output");
                        let mut merged = format!("{}{}", cur, chunk);
                        if merged.len() > 24000 {
                            merged = merged
                                .chars()
                                .rev()
                                .take(24000)
                                .collect::<String>()
                                .chars()
                                .rev()
                                .collect();
                        }
                        j["output"] = Value::String(merged);
                        hit = true;
                    }
                }
                if hit {
                    set_dk_terms(terms);
                    if dk_tab() == Some("terms".to_string()) {
                        dk_soon();
                    }
                }
            }
        }
        _ => {}
    }
    dk_count();
    let now = format!("{}|{}", dk_phase(), dk_tool());
    if dk_tab().is_some() && now != was {
        dk_render();
    }
}

// ------------------------------------------------------------------ init

/// `dkInit()` — 胶囊切换、面板外点击收起、5 秒兜底轮询、初始计数与快照。
pub fn dk_init() {
    for b in dom::qsa(".dpill") {
        let b2 = b.clone();
        dom::on_click(&b, move |ev: Event| {
            dom::stop(&ev);
            let k = dom::data(&b2, "dk");
            let next = if dk_tab().as_deref() == Some(k.as_str()) {
                None
            } else {
                Some(k.clone())
            };
            set_dk_tab(next.clone());
            if let Some(panel) = dom::by_id("dkpanel") {
                dom::set_hidden(&panel, next.is_none());
            }
            for x in dom::qsa(".dpill") {
                let on = match &next {
                    Some(n) => dom::data(&x, "dk") == *n,
                    None => false,
                };
                dom::cls(&x, "on", on);
            }
            if next.is_some() {
                dk_render();
                api::spawn(async { dk_load().await });
            }
        });
    }

    if let Some(x) = dom::by_id("dk-x") {
        dom::on_click(&x, |ev: Event| {
            dom::stop(&ev);
            set_dk_tab(None);
            if let Some(panel) = dom::by_id("dkpanel") {
                dom::set_hidden(&panel, true);
            }
            for x in dom::qsa(".dpill") {
                dom::rm_cls(&x, "on");
            }
        });
    }

    // 点面板外收起；面板内的点击（输入框、按钮）不要误收。
    let cb = Closure::<dyn Fn(Event)>::new(|ev: Event| {
        if dk_tab().is_none() {
            return;
        }
        let in_dock = dom::target_el(&ev)
            .map(|t| dom::closest(&t, "#dock").is_some())
            .unwrap_or(false);
        if in_dock {
            return;
        }
        set_dk_tab(None);
        if let Some(panel) = dom::by_id("dkpanel") {
            dom::set_hidden(&panel, true);
        }
        for x in dom::qsa(".dpill") {
            dom::rm_cls(&x, "on");
        }
    });
    let _ = dom::doc().add_event_listener_with_callback("click", cb.as_ref().unchecked_ref());
    cb.forget();

    // 后台数据 5 秒一刷（页面不可见 / 停靠面板没展开时不刷）。事件路径是实时的，这里只兜底。
    dom::set_interval(5000, || {
        if !dom::doc().hidden() && dk_tab().is_some() {
            api::spawn(async { dk_load().await });
        }
    });
    dk_count();
    api::spawn(async { dk_load().await });
}

/// 模块级 init（本模块无旧顶层可执行语句；旧 dkInit 见 [`dk_init`]）。
pub fn init() {}

// ------------------------------------------------------------------ small helpers

fn to_exit_str(v: &Value) -> String {
    match v {
        Value::String(s) => s.clone(),
        Value::Number(n) => n.to_string(),
        Value::Bool(b) => b.to_string(),
        _ => String::new(),
    }
}
