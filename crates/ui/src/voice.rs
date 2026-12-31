//! 语音输入（流式出字）+ 附件选择 / 拖拽 / 粘贴 / 附件渲染。
//! 移植自 legacy-js.txt 11055–11542（voice 段）。
//!
//! 外层语音浮条（.mrec）、麦克风按钮、#atts 芯片、拖拽 / 粘贴事件均按旧 DOM id /
//! class / 文案原样保留。

use crate::api;
use crate::chat_msg;
use crate::chat_run;
use crate::dom::{self, El};
use crate::i18n;
use crate::icons;
use crate::image;
use crate::state;
use crate::ui_kit;
use crate::util;
use serde_json::Value;
use std::cell::RefCell;
use std::collections::HashSet;
use wasm_bindgen::closure::Closure;
use wasm_bindgen::prelude::*;
use wasm_bindgen::JsCast;
use wasm_bindgen_futures::JsFuture;
use web_sys::{File, HtmlImageElement, HtmlTextAreaElement, RequestInit, Response, Url};

// ------------------------------------------------------------------ 顶层状态

/// 一次录音会话（legacy `rec` 对象）。
struct Rec {
    id: u64,
    stream: JsValue,
    ac: JsValue,
    sp: JsValue,
    src: JsValue,
    chunks: Vec<js_sys::Float32Array>,
    src_rate: f64,
    start_ts: f64,
    max_secs: f64,
    engine: String,
    st: Value,
    pre: String,
    post: String,
    committed: String,
    partial_text: String,
    seg_start: usize,
    req_busy: bool,
    stopping: bool,
    last_rms: f64,
    last_voice_ts: f64,
    partial_ms: f64,
    seg_max: f64,
    streaming: bool,
    last_engine: String,
    timer_int: i32,
    wave_raf: i32,
    proc_closure: Option<Closure<dyn Fn(web_sys::Event)>>,
}

thread_local! {
    static V_REC: RefCell<Option<Rec>> = RefCell::new(None);
    static REC_ID: RefCell<u64> = RefCell::new(0);
    static OBJ_URLS: RefCell<HashSet<String>> = RefCell::new(HashSet::new());
    static DOC_HANDLERS: RefCell<Vec<Closure<dyn Fn(web_sys::Event)>>> = RefCell::new(Vec::new());
}

crate::gcell!(vs: Option<Value> = None);
crate::gcell!(v_status_at: f64 = 0.0);

fn with_rec<F, R>(f: F) -> R
where
    F: FnOnce(Option<&mut Rec>) -> R,
{
    V_REC.with(|c| f(c.borrow_mut().as_mut()))
}
fn rec_present() -> bool {
    V_REC.with(|c| c.borrow().is_some())
}
fn rec_id() -> u64 {
    with_rec(|r| r.map(|r| r.id).unwrap_or(0))
}

fn js_err(e: JsValue) -> String {
    js_sys::JSON::stringify(&e)
        .ok()
        .and_then(|s| s.as_string())
        .unwrap_or_else(|| "unknown error".to_string())
}

// ------------------------------------------------------------------ DOM 助手

fn ta_el() -> Option<El> {
    dom::by_id("ta")
}
fn v_btn() -> Option<El> {
    dom::by_id("micbtn")
}
fn fit() {
    // legacy `fit`（chat_run 段）：按内容高度伸缩 textarea，上限 200px。
    if let Some(t) = ta_el() {
        let style = js_sys::Reflect::get(&t, &JsValue::from_str("style")).ok();
        if let Some(s) = style.and_then(|s| s.dyn_into::<web_sys::CssStyleDeclaration>().ok()) {
            let _ = s.set_property("height", "24px");
            let h = dom::scroll_height(&t).min(200.0);
            let _ = s.set_property("height", &format!("{}px", h));
        }
    }
}

// ------------------------------------------------------------------ 语音状态

/** GET /voice/status，800ms 缓存（legacy vStatus）。 */
pub async fn v_status(force: bool) -> Result<Value, String> {
    let now = dom::now_ms();
    if !force && vs().is_some() && now - v_status_at() < 800.0 {
        return Ok(vs().unwrap_or(Value::Null));
    }
    match api::get("/voice/status").await {
        Ok(d) => {
            set_vs(Some(d.clone()));
            set_v_status_at(now);
            Ok(d)
        }
        Err(e) => Err(e),
    }
}

/// 各引擎流式策略（legacy vStreamPolicy）。
fn v_stream_policy(eng: &str, st: &Value) -> (bool, f64, f64) {
    if eng == "local" {
        return (true, 800.0, 12.0);
    }
    if eng == "deepseek" {
        return (true, 1200.0, 60.0);
    }
    let preset = util::vstr(st, "preset");
    // Groq 每请求最低计费 10s：边录边转写会让计费按请求数翻倍，这里明确不流式。
    if preset == "groq" {
        return (false, 0.0, 25.0);
    }
    if preset == "zhipu" {
        return (true, 1200.0, 28.0);
    }
    (true, 1200.0, 20.0)
}

/// 拼接两段转写文本：中文直接相连，英数之间补空格（legacy vJoin）。
fn v_join(a: &str, b: &str) -> String {
    let a = a.trim();
    let b = b.trim();
    if a.is_empty() {
        return b.to_string();
    }
    if b.is_empty() {
        return a.to_string();
    }
    let a_ascii = a.chars().last().map(|c| c.is_ascii_alphanumeric()).unwrap_or(false);
    let b_ascii = b.chars().next().map(|c| c.is_ascii_alphanumeric()).unwrap_or(false);
    if a_ascii && b_ascii {
        format!("{} {}", a, b)
    } else {
        format!("{}{}", a, b)
    }
}

fn v_seg_samples(rec: &Rec) -> usize {
    let mut n = 0usize;
    for i in rec.seg_start..rec.chunks.len() {
        n += rec.chunks[i].length() as usize;
    }
    n
}
fn v_seg_dur(rec: &Rec) -> f64 {
    v_seg_samples(rec) as f64 / rec.src_rate
}

/** 把输入框里「本次语音所占的那一段」整体替换成 text（legacy vSetTa）。 */
fn v_set_ta(rec: &Rec, text: &str) {
    let Some(ta) = ta_el() else { return };
    dom::set_val(&ta, &format!("{}{}{}", rec.pre, text, rec.post));
    let pos = rec.pre.len() + text.len();
    if let Some(t) = ta.dyn_ref::<HtmlTextAreaElement>() {
        let _ = t.set_selection_start(Some(pos as u32));
        let _ = t.set_selection_end(Some(pos as u32));
    }
    if let Ok(ev) = web_sys::Event::new("input") {
        let _ = dom::doc().dispatch_event(&ev);
    }
    fit();
}

fn v_stream_text(rec: &Rec) -> String {
    v_join(&rec.committed, &rec.partial_text)
}
fn v_render_stream(rec: &Rec) {
    if rec_id() == rec.id {
        v_set_ta(rec, &v_stream_text(rec));
    }
}

// ------------------------------------------------------------------ WAV 编码

/** 把浮点音频块重采样到 16kHz 并编码成 16-bit PCM WAV（legacy buildWav）。 */
fn build_wav(chunks: &[js_sys::Float32Array], src_rate: f64, min_samples: Option<u32>) -> Option<js_sys::ArrayBuffer> {
    let mut total = 0usize;
    for c in chunks {
        total += c.length() as usize;
    }
    if total == 0 {
        return None;
    }
    let mut f: Vec<f32> = Vec::with_capacity(total);
    for c in chunks {
        for i in 0..c.length() {
            f.push(c.get_index(i));
        }
    }
    let target = 16000.0f64;
    if src_rate > 0.0 && src_rate != target {
        let ratio = target / src_rate;
        let out_len = ((f.len() as f64) * ratio).floor() as usize;
        let mut out = Vec::with_capacity(out_len);
        for i in 0..out_len {
            let x = i as f64 / ratio;
            let i0 = x.floor() as usize;
            let i1 = (f.len() - 1).min(i0 + 1);
            let frac = x - i0 as f64;
            out.push(f[i0] * (1.0 - frac as f32) + f[i1] * frac as f32);
        }
        f = out;
    }
    let min = min_samples.unwrap_or(4800) as usize;
    if f.len() < min {
        return None;
    }
    let n = f.len();
    let byte_len = 44usize + n * 2;
    let buf = js_sys::ArrayBuffer::new(byte_len as u32);
    let dv = js_sys::DataView::new(&buf, 0, byte_len);
    let u32 = |off: usize, v: u32| dv.set_uint32_endian(off, v, true);
    let u16 = |off: usize, v: u16| dv.set_uint16_endian(off, v, true);
    u32(0, 0x46464952);
    u32(4, 36 + (n * 2) as u32);
    u32(8, 0x45564157);
    u32(12, 0x20746d66);
    u32(16, 16);
    u16(20, 1);
    u16(22, 1);
    u32(24, target as u32);
    u32(28, (target * 2.0) as u32);
    u16(32, 2);
    u16(34, 16);
    u32(36, 0x61746164);
    u32(40, (n * 2) as u32);
    for i in 0..n {
        let s = f[i].clamp(-1.0, 1.0);
        let v = if s < 0.0 { (s * 32768.0) as i16 } else { (s * 32767.0) as i16 };
        dv.set_int16_endian(44 + i * 2, v, true);
    }
    Some(buf)
}

// ------------------------------------------------------------------ 转写上传

/** POST 音频到 /api/voice/transcribe，返回 (ok, status, parsed)（legacy vPostWav）。 */
async fn post_wav(wav: &js_sys::ArrayBuffer) -> (bool, u16, Value) {
    let init = RequestInit::new();
    init.set_method("POST");
    let headers = web_sys::Headers::new().unwrap();
    let _ = headers.set("X-Parable-Token", &api::token());
    let _ = headers.set("Content-Type", "audio/wav");
    init.set_headers(&headers);
    init.set_body(&JsValue::from(wav));
    let win = dom::win();
    let resp = match JsFuture::from(win.fetch_with_str_and_init("/api/voice/transcribe", &init)).await {
        Ok(r) => r.dyn_into::<Response>().unwrap(),
        Err(e) => return (false, 0, serde_json::json!({ "raw": js_err(e) })),
    };
    let ok = resp.ok();
    let status = resp.status();
    let tx = match JsFuture::from(resp.text().unwrap()).await {
        Ok(t) => t.as_string().unwrap_or_default(),
        Err(_) => String::new(),
    };
    let j: Value = if tx.is_empty() {
        Value::Null
    } else {
        match serde_json::from_str::<Value>(&tx) {
            Ok(v) => v,
            Err(_) => serde_json::json!({ "raw": tx }),
        }
    };
    (ok, status, j)
}

/** 中间结果：当前未封口段送转写并刷新输入框（串行，不堆叠请求）。 */
async fn v_partial_tick(id: u64) {
    let prepared = with_rec(|r| {
        let Some(r) = r else { return None };
        if r.req_busy || r.stopping {
            return None;
        }
        if v_seg_dur(r) < 0.45 {
            return None;
        }
        let seg: Vec<js_sys::Float32Array> = r.chunks[r.seg_start..].to_vec();
        let Some(wav) = build_wav(&seg, r.src_rate, None) else { return None };
        r.req_busy = true;
        Some(wav)
    });
    let Some(wav) = prepared else { return };
    let res = async {
        let (ok, _, j) = post_wav(&wav).await;
        (ok, j)
    }
    .await;
    with_rec(|r| {
        let Some(r) = r else { return };
        r.req_busy = false;
        if r.id != id {
            return;
        }
        let (ok, j) = res;
        if ok && util::truthy(&j) && util::vbool(&j, "ok", false) {
            r.partial_text = util::vstr(&j, "text").trim().to_string();
            let eng = util::vstr(&j, "engine");
            if !eng.is_empty() {
                r.last_engine = eng;
            }
        }
    });
    with_rec(|r| {
        if let Some(r) = r {
            v_render_stream(r);
        }
    });
}

/** 段封口：当前段整段转写追加进 committed，然后从下一块开始新段（legacy vCloseSeg）。 */
async fn v_close_seg(id: u64) -> bool {
    let prepared = with_rec(|r| {
        let Some(r) = r else { return None };
        if r.req_busy || r.stopping {
            return None;
        }
        let cut = r.chunks.len();
        if v_seg_dur(r) < 0.45 {
            r.seg_start = cut;
            r.partial_text = String::new();
            return None;
        }
        let seg: Vec<js_sys::Float32Array> = r.chunks[r.seg_start..cut].to_vec();
        let Some(wav) = build_wav(&seg, r.src_rate, None) else {
            r.seg_start = cut;
            r.partial_text = String::new();
            return None;
        };
        r.req_busy = true;
        Some((wav, cut))
    });
    let Some((wav, cut)) = prepared else { return false };
    let res = async {
        let (ok, _, j) = post_wav(&wav).await;
        (ok, j)
    }
    .await;
    let mut advanced = false;
    with_rec(|r| {
        let Some(r) = r else { return };
        r.req_busy = false;
        if r.id != id {
            return; // 已停止：不回写 committed、不推进 segStart，尾段由 vStop 兜底
        }
        let (ok, j) = res;
        if ok && util::truthy(&j) && util::vbool(&j, "ok", false) {
            let txt = util::vstr(&j, "text").trim().to_string();
            r.committed = v_join(&r.committed, &txt);
            let eng = util::vstr(&j, "engine");
            if !eng.is_empty() {
                r.last_engine = eng;
            }
        }
        r.seg_start = cut;
        r.partial_text = String::new();
        advanced = true;
    });
    with_rec(|r| {
        if let Some(r) = r {
            v_render_stream(r);
        }
    });
    advanced
}

// ------------------------------------------------------------------ 录音浮条

/** 取（或创建）录音浮条 .mrec，并绑定取消 / 结束按钮（legacy ensureMrec）。 */
fn ensure_mrec() -> Option<El> {
    let m = dom::qs(".mrec");
    let m = if let Some(m) = m {
        m
    } else {
        let m = dom::create("div");
        dom::attr(&m, "class", "mrec");
        dom::append(&dom::body(), &m);
        m
    };
    let bound = dom::get_attr(&m, "data-v-bound").unwrap_or_default();
    if bound != "1" {
        dom::attr(&m, "data-v-bound", "1");
        let nbar = 11;
        let bars: String = (0..nbar).map(|_| "<i></i>").collect();
        let html = format!(
            "<button class=\"mr-btn mr-x\" type=\"button\" title=\"取消录音\" aria-label=\"取消录音\">{x}</button><div class=\"mr-wave\">{bars}</div><span class=\"mr-tx\"><span class=\"dot\"></span>正在识别…</span><button class=\"mr-btn mr-go\" type=\"button\" title=\"结束录音并填入输入框\" aria-label=\"结束录音并填入输入框\">{send}</button>",
            x = icons::ic("x"),
            send = icons::ic("send"),
        );
        dom::html(&m, &html);
        if let Some(xb) = dom::qs_in(&m, ".mr-x") {
            dom::on_click(&xb, |ev| {
                dom::prevent(&ev);
                dom::stop(&ev);
                v_cancel();
            });
        }
        if let Some(gb) = dom::qs_in(&m, ".mr-go") {
            dom::on_click(&gb, |ev| {
                dom::prevent(&ev);
                dom::stop(&ev);
                api::spawn(async move { v_finish().await });
            });
        }
    }
 Some(m)
}

/** 波形：按麦克风 RMS 驱动竖条上下起伏，rAF 驱动，停止即清（legacy vWaveLoop）。 */
fn v_wave_step(id: u64) {
    let alive = with_rec(|r| r.map(|r| r.id == id && !r.stopping).unwrap_or(false));
    if !alive {
        return;
    }
    let bars = dom::qsa(".mrec .mr-wave i");
    if !bars.is_empty() {
        let t = dom::now_ms() / 1000.0;
        let lv = with_rec(|r| r.map(|r| (r.last_rms / 0.11).min(1.0)).unwrap_or(0.0));
        let len = bars.len();
        for (i, b) in bars.iter().enumerate() {
            let c = 1.0 - (i as f64 - (len as f64 - 1.0) / 2.0).abs() / len as f64;
            let wob = 0.55 + 0.45 * (t * 9.5 + i as f64 * 1.17).sin();
            let h = 4.0 + ((1.0 + lv * 26.0) * c * wob).round();
            let h = h.clamp(4.0, 30.0);
            dom::style(b, "height", &format!("{}px", h));
        }
    }
    let id2 = with_rec(|r| r.map(|r| r.id).unwrap_or(0));
    if id2 == id {
        let cb = Closure::once_into_js(move || v_wave_step(id));
        if let Ok(raf) = dom::win().request_animation_frame(cb.unchecked_ref()) {
            with_rec(|r| {
                if let Some(r) = r {
                    r.wave_raf = raf;
                }
            });
        }
    }
}

fn v_wave_loop(rec: &mut Rec) {
    let id = rec.id;
    let cb = Closure::once_into_js(move || v_wave_step(id));
    if let Ok(raf) = dom::win().request_animation_frame(cb.unchecked_ref()) {
        rec.wave_raf = raf;
    }
}

fn fmt_clock(secs: f64) -> String {
    let mm = (secs / 60.0).floor() as u32;
    let ss = (secs % 60.0).floor() as u32;
    format!("{:02}:{:02}", mm, ss)
}

fn v_open_settings() {
    // legacy openSet('v')：models_page 段尚未落地；待其导出 open_set 后对齐。
    ui_kit::go_spawn(Some("settings"), false);
}

/// 取消录音：丢弃本次音频与中间结果，输入框恢复为录音前内容（legacy vCancel）。
pub fn v_cancel() {
    if !rec_present() {
        return;
    }
    with_rec(|r| {
        if let Some(rec) = r {
            rec.stopping = true;
            dom::clear_interval(rec.timer_int);
            if rec.wave_raf != 0 {
                let _ = dom::win().cancel_animation_frame(rec.wave_raf);
            }
            disconnect_node(&rec.src);
            disconnect_node(&rec.sp);
            stop_tracks(&rec.stream);
            close_ac(&rec.ac);
            v_set_ta(rec, "");
        }
    });
    V_REC.with(|c| *c.borrow_mut() = None);
    if let Some(m) = dom::qs(".mrec") {
        dom::remove(&m);
    }
    if let Some(btn) = v_btn() {
        dom::rm_cls(&btn, "rec");
        dom::rm_cls(&btn, "busy");
        dom::set_title(&btn, "语音输入");
    }
    ui_kit::toast("已取消录音");
}

/// 浮条 ↑：结束录音、定稿写回输入框（只回填 #ta，不触发发送）。
pub async fn v_finish() {
    if rec_present() {
        v_stop().await;
    }
}

fn disconnect_node(node: &JsValue) {
    if let Ok(f) = js_sys::Reflect::get(node, &JsValue::from_str("disconnect")) {
        if let Ok(f) = f.dyn_into::<js_sys::Function>() {
            let _ = f.call0(node);
        }
    }
}
fn stop_tracks(stream: &JsValue) {
    if let Ok(f) = js_sys::Reflect::get(stream, &JsValue::from_str("getTracks")) {
        if let Ok(f) = f.dyn_into::<js_sys::Function>() {
            if let Ok(tracks) = f.call0(stream) {
                if let Ok(arr) = tracks.dyn_into::<js_sys::Array>() {
                    for i in 0..arr.length() {
                        if let Some(t) = arr.get(i).dyn_ref::<js_sys::Object>() {
                            if let Ok(stop) = js_sys::Reflect::get(t, &JsValue::from_str("stop")) {
                                if let Ok(stop) = stop.dyn_into::<js_sys::Function>() {
                                    let _ = stop.call0(t);
                                }
                            }
                        }
                    }
                }
            }
        }
    }
}
fn close_ac(ac: &JsValue) {
    if let Ok(f) = js_sys::Reflect::get(ac, &JsValue::from_str("close")) {
        if let Ok(f) = f.dyn_into::<js_sys::Function>() {
            let _ = f.call0(ac);
        }
    }
}

/** 开始录音（legacy vStart）。 */
pub async fn v_start() {
    let Some(btn) = v_btn() else { return };
    if rec_present() {
        return;
    }
    let st = match v_status(true).await {
        Ok(s) => s,
        Err(e) => {
            ui_kit::toast(&format!("语音服务不可用：{}", e));
            return;
        }
    };
    let eng = {
        let e = util::vstr(&st, "engine");
        if e.is_empty() { "local".to_string() } else { e }
    };
    if eng == "local" {
        let local = util::vget(&st, "local");
        if !util::vbool(&local, "ready", false) {
            ui_kit::toast("本地语音模型尚未安装，请在 设置 → 语音输入 下载安装");
            v_open_settings();
            return;
        }
    } else if eng == "deepseek" {
        let ds = util::vget(&st, "deepseek");
        if !util::vbool(&ds, "has_key", false) {
            ui_kit::toast("尚未配置 DeepSeek API Key，已打开 设置 → 语音输入");
            v_open_settings();
            return;
        }
    } else if eng == "cloud" && !util::vbool(&st, "cloud_ready", false) {
        ui_kit::toast("云端语音引擎尚未配置完整，已打开 设置 → 语音输入");
        v_open_settings();
        return;
    }

    // 打开麦克风
    let cons = js_sys::Object::new();
    let audio = js_sys::Object::new();
    let _ = js_sys::Reflect::set(&audio, &JsValue::from_str("echoCancellation"), &JsValue::TRUE);
    let _ = js_sys::Reflect::set(&audio, &JsValue::from_str("noiseSuppression"), &JsValue::TRUE);
    let _ = js_sys::Reflect::set(&audio, &JsValue::from_str("channelCount"), &JsValue::from_f64(1.0));
    let _ = js_sys::Reflect::set(&cons, &JsValue::from_str("audio"), &audio);
    let stream: JsValue = {
        let md = js_sys::Reflect::get(&dom::win().navigator(), &JsValue::from_str("mediaDevices")).ok();
        let get = md.and_then(|md| {
            js_sys::Reflect::get(&md, &JsValue::from_str("getUserMedia"))
                .ok()
                .and_then(|f| f.dyn_into::<js_sys::Function>().ok().map(|f| (md, f)))
        });
        match get {
            Some((md, f)) => match f.call1(&md, &cons) {
                Ok(p) => match JsFuture::from(p.dyn_into::<js_sys::Promise>().unwrap()).await {
                    Ok(s) => s,
                    Err(err) => {
                        v_mic_error(&err);
                        return;
                    }
                },
                Err(err) => {
                    v_mic_error(&err);
                    return;
                }
            },
            None => {
                ui_kit::toast("无法开始录音：浏览器不支持麦克风");
                return;
            }
        }
    };

    // AudioContext（16kHz 优先；不支持则默认）
    let ctor = match js_sys::Reflect::get(&dom::win(), &JsValue::from_str("AudioContext"))
        .and_then(|c| c.dyn_into::<js_sys::Function>())
    {
        Ok(c) => c,
        Err(_) => {
            ui_kit::toast("当前环境不支持音频采集");
            return;
        }
    };
    let ac_opts = js_sys::Object::new();
    let _ = js_sys::Reflect::set(&ac_opts, &JsValue::from_str("sampleRate"), &JsValue::from_f64(16000.0));
    let ac = match js_sys::Reflect::construct(&ctor, &js_sys::Array::of1(&ac_opts)) {
        Ok(a) => a,
        Err(_) => js_sys::Reflect::construct(&ctor, &js_sys::Array::of1(&js_sys::Object::new())).unwrap_or(JsValue::UNDEFINED),
    };
    if let Ok(resume) = js_sys::Reflect::get(&ac, &JsValue::from_str("resume")) {
        if let Ok(resume) = resume.dyn_into::<js_sys::Function>() {
            let _ = resume.call0(&ac);
        }
    }
    let src = call_method(&ac, "createMediaStreamSource", &[stream.clone()]);
    let sp = call_method(&ac, "createScriptProcessor", &[JsValue::from_f64(4096.0), JsValue::from_f64(1.0), JsValue::from_f64(1.0)]);
    let src_rate = js_sys::Reflect::get(&ac, &JsValue::from_str("sampleRate"))
        .ok()
        .and_then(|v| v.as_f64())
        .unwrap_or(16000.0);

    // 锚点：本次语音插入到输入框当前位置（选区起点）。
    let ta = ta_el();
    let a0 = ta
        .as_ref()
        .and_then(|t| t.dyn_ref::<HtmlTextAreaElement>())
        .and_then(|t| t.selection_start().ok().flatten())
        .or_else(|| ta.as_ref().map(|t| dom::val(t).len() as u32))
        .unwrap_or(0) as usize;
    let ta_val = ta.as_ref().map(|t| dom::val(t)).unwrap_or_default();
    let pre0 = ta_val.chars().take(a0).collect::<String>();
    let post = ta_val.chars().skip(a0).collect::<String>();
    let mut pre = pre0;
    if !pre.is_empty() && !pre.chars().last().map(|c| c.is_whitespace()).unwrap_or(false) {
        pre.push(' ');
    }

    let max_secs = if eng == "deepseek" {
        115.0
    } else if eng == "cloud" && util::vstr(&st, "preset") == "zhipu" {
        28.0
    } else {
        300.0
    };
    let (partial, partial_ms, seg_max) = v_stream_policy(&eng, &st);

    let id = REC_ID.with(|c| {
        *c.borrow_mut() += 1;
        *c.borrow()
    });

    let mut rec = Rec {
        id,
        stream: stream.clone(),
        ac: ac.clone(),
        sp: sp.clone(),
        src: src.clone(),
        chunks: Vec::new(),
        src_rate,
        start_ts: dom::now_ms(),
        max_secs,
        engine: eng.clone(),
        st: st.clone(),
        pre,
        post,
        committed: String::new(),
        partial_text: String::new(),
        seg_start: 0,
        req_busy: false,
        stopping: false,
        last_rms: 0.0,
        last_voice_ts: dom::now_ms(),
        partial_ms,
        seg_max,
        streaming: partial,
        last_engine: eng.clone(),
        timer_int: 0,
        wave_raf: 0,
        proc_closure: None,
    };

    // 采集回调：push 样本 + 计算 RMS。
    let proc_id = id;
    let cb = Closure::new(move |ev: web_sys::Event| {
        let ib = js_sys::Reflect::get(&ev, &JsValue::from_str("inputBuffer")).ok();
        let Some(ib) = ib else { return };
        let ch = js_sys::Reflect::get(&ib, &JsValue::from_str("getChannelData")).ok();
        let Some(ch) = ch.and_then(|c| c.dyn_into::<js_sys::Function>().ok()) else { return };
        let data = match ch.call1(&ib, &JsValue::from_f64(0.0)) {
            Ok(d) => d.dyn_into::<js_sys::Float32Array>().unwrap(),
            Err(_) => return,
        };
        let mut sq = 0.0f64;
        let len = data.length();
        let mut i = 0;
        while i < len {
            let v = data.get_index(i);
            sq += (v as f64) * (v as f64);
            i += 4;
        }
        let n = (len as f64 / 4.0).ceil().max(1.0);
        let rms = (sq / n).sqrt();
        V_REC.with(|c| {
            if let Some(r) = c.borrow_mut().as_mut() {
                if r.id != proc_id {
                    return;
                }
                r.chunks.push(data);
                r.last_rms = rms;
                if rms > 0.012 {
                    r.last_voice_ts = dom::now_ms();
                }
            }
        });
    });
    let _ = js_sys::Reflect::set(&sp, &JsValue::from_str("onaudioprocess"), cb.as_ref());
    rec.proc_closure = Some(cb);

    connect_node(&src, &sp);
    let dest = js_sys::Reflect::get(&ac, &JsValue::from_str("destination")).unwrap_or(JsValue::UNDEFINED);
    connect_node(&sp, &dest);

    V_REC.with(|c| *c.borrow_mut() = Some(rec));
    dom::add_cls(&btn, "rec");
    if let Some(mrec) = ensure_mrec() {
        dom::rm_cls(&mrec, "transcribing");
    }

    // 计时按钮标题
    let timer_id = dom::set_interval(200, move || {
        let alive = with_rec(|r| r.map(|r| r.id == id && !r.stopping).unwrap_or(false));
        if !alive {
            return;
        }
        let secs = with_rec(|r| r.map(|r| (dom::now_ms() - r.start_ts) / 1000.0).unwrap_or(0.0));
        if let Some(b) = v_btn() {
            dom::set_title(&b, &format!("录音中 {}", fmt_clock(secs)));
        }
        if secs >= with_rec(|r| r.map(|r| r.max_secs).unwrap_or(300.0)) {
            api::spawn(async move { v_stop().await });
        }
    });
    with_rec(|r| {
        if let Some(r) = r {
            r.timer_int = timer_id;
        }
    });
    with_rec(|r| {
        if let Some(r) = r {
            v_wave_loop(r);
        }
    });

    // 流式循环：每 partialMs 刷新中间结果；到 segMax 或停顿则封口。
    if partial {
        let partial_ms_u = partial_ms as i32;
        api::spawn(async move {
            loop {
                util::sleep(partial_ms_u).await;
                let alive = with_rec(|r| r.map(|r| r.id == id && !r.stopping && !r.req_busy).unwrap_or(false));
                if !alive {
                    break;
                }
                let (seg_dur, silent, has_partial, seg_max) = with_rec(|r| {
                    let Some(r) = r else { return (0.0, true, false, 20.0) };
                    (
                        v_seg_dur(r),
                        dom::now_ms() - r.last_voice_ts > 900.0,
                        !r.partial_text.trim().is_empty(),
                        r.seg_max,
                    )
                });
                if seg_dur >= seg_max || (seg_dur >= 1.6 && silent && has_partial) {
                    api::spawn(async move { let _ = v_close_seg(id).await; });
                } else if seg_dur >= 0.45 {
                    api::spawn(async move { v_partial_tick(id).await });
                }
            }
        });
    }
}

fn v_mic_error(err: &JsValue) {
    let name = js_sys::Reflect::get(err, &JsValue::from_str("name"))
        .ok()
        .and_then(|v| v.as_string())
        .unwrap_or_default();
    match name.as_str() {
        "NotAllowedError" | "SecurityError" => {
            ui_kit::toast("麦克风权限被拒绝：请到 Windows 设置 → 隐私和安全性 → 麦克风 → 打开「允许桌面应用访问麦克风」，然后重试");
        }
        "NotFoundError" | "OverconstrainedError" => ui_kit::toast("未检测到麦克风设备"),
        "NotReadableError" => ui_kit::toast("麦克风被其他程序占用，请关闭后重试"),
        _ => {
            let msg = js_sys::Reflect::get(err, &JsValue::from_str("message"))
                .ok()
                .and_then(|v| v.as_string())
                .unwrap_or_else(|| js_err(err.clone()));
            ui_kit::toast(&format!("无法开始录音：{}", msg));
        }
    }
}

fn call_method(obj: &JsValue, name: &str, args: &[JsValue]) -> JsValue {
    let f = js_sys::Reflect::get(obj, &JsValue::from_str(name)).ok();
    let Some(f) = f.and_then(|f| f.dyn_into::<js_sys::Function>().ok()) else { return JsValue::UNDEFINED };
    let arr = js_sys::Array::new();
    for a in args {
        arr.push(a);
    }
    f.apply(obj, &arr).unwrap_or(JsValue::UNDEFINED)
}
fn connect_node(from: &JsValue, to: &JsValue) {
    if let Ok(f) = js_sys::Reflect::get(from, &JsValue::from_str("connect")) {
        if let Ok(f) = f.dyn_into::<js_sys::Function>() {
            let _ = f.call1(from, to);
        }
    }
}

/// 结束录音：排空在途请求 → 尾段整段转写 → 写回输入框（legacy vStop）。
pub async fn v_stop() {
    if !rec_present() {
        return;
    }
    with_rec(|r| {
        if let Some(rec) = r {
            rec.stopping = true;
        }
    });
    let btn = v_btn();
    let timer = with_rec(|r| r.map(|r| r.timer_int).unwrap_or(0));
    let wave = with_rec(|r| r.map(|r| r.wave_raf).unwrap_or(0));
    dom::clear_interval(timer);
    if wave != 0 {
        let _ = dom::win().cancel_animation_frame(wave);
    }
    with_rec(|r| {
        if let Some(rec) = r {
            disconnect_node(&rec.src);
            disconnect_node(&rec.sp);
            stop_tracks(&rec.stream);
            close_ac(&rec.ac);
        }
    });
    let mrec = dom::qs(".mrec");
    if let Some(b) = &btn {
        dom::rm_cls(b, "rec");
    }
    let dur = with_rec(|r| r.map(|r| (dom::now_ms() - r.start_ts) / 1000.0).unwrap_or(0.0));
    if dur < 0.3 {
        if let Some(m) = mrec {
            dom::remove(&m);
        }
        ui_kit::toast("录音太短");
        if let Some(b) = &btn {
            dom::set_title(b, "语音输入");
        }
        V_REC.with(|c| *c.borrow_mut() = None);
        return;
    }
    if let Some(b) = &btn {
        dom::add_cls(b, "busy");
        dom::set_title(b, "识别中…");
    }
    if let Some(m) = &mrec {
        dom::add_cls(m, "transcribing");
    }

    // 排空在途的封口 / 中间请求：等 committed 与 segStart 稳定，避免尾段快照重复转写。
    let deadline = dom::now_ms() + 8000.0;
    while with_rec(|r| r.map(|r| r.req_busy).unwrap_or(false)) && dom::now_ms() < deadline {
        util::sleep(25).await;
    }

    let res = async {
        let seg = with_rec(|r| {
            let Some(r) = r else { return Vec::new() };
            r.chunks[r.seg_start..].to_vec()
        });
        let seg_dur = with_rec(|r| r.map(|r| v_seg_dur(r)).unwrap_or(0.0));
        let wav = if seg_dur >= 0.3 {
            with_rec(|r| r.map(|r| build_wav(&seg, r.src_rate, None)).flatten())
        } else {
            None
        };
        if let Some(wav) = wav {
            let (ok, j, status) = {
                let (ok, status, j) = post_wav(&wav).await;
                (ok, j, status)
            };
            if ok && util::truthy(&j) && util::vbool(&j, "ok", false) {
                (
                    util::vstr(&j, "text").trim().to_string(),
                    String::new(),
                    util::vstr(&j, "engine"),
                    util::vnum(&j, "ms", -1.0),
                )
            } else {
                let e = util::vstr(&j, "error");
                (
                    String::new(),
                    if e.is_empty() { format!("HTTP {}", status) } else { e },
                    String::new(),
                    -1.0,
                )
            }
        } else {
            (String::new(), String::new(), String::new(), -1.0)
        }
    }
    .await;
    let mut tail = res.0;
    let mut err_msg = res.1;
    let mut eng_name = with_rec(|r| r.map(|r| r.last_engine.clone()).unwrap_or_else(|| "local".to_string()));
    let mut ms: Option<f64> = None;
    if !res.2.is_empty() {
        eng_name = res.2;
    }
    if res.3 >= 0.0 {
        ms = Some(res.3);
    }

    let committed = with_rec(|r| r.map(|r| r.committed.clone()).unwrap_or_default());
    let partial = with_rec(|r| r.map(|r| v_stream_text(r)).unwrap_or_default());
    let pre = with_rec(|r| r.map(|r| r.pre.clone()).unwrap_or_default());
    let used_stream;
    let mut final_text = v_join(&committed, &tail);
    used_stream = final_text.is_empty() && !partial.is_empty();
    if final_text.is_empty() {
        final_text = partial; // 兜底：整段收尾失败时保留最后一次中间结果
    }
    if final_text.is_empty() {
        let m = if err_msg.is_empty() { "没有识别到语音内容".to_string() } else { format!("转写失败：{}", err_msg) };
        ui_kit::toast(&m);
    } else {
        with_rec(|r| {
            if let Some(r) = r {
                v_set_ta(r, &final_text);
            }
        });
        if let Some(ta) = ta_el() {
            dom::focus(&ta);
            if let Some(t) = ta.dyn_ref::<HtmlTextAreaElement>() {
                let pos = pre.len() + final_text.len();
                let _ = t.set_selection_start(Some(pos as u32));
                let _ = t.set_selection_end(Some(pos as u32));
            }
        }
        if used_stream || (!err_msg.is_empty() && tail.is_empty() && !committed.is_empty()) {
            ui_kit::toast(&format!("已插入已识别的文字（整段收尾失败：{}）", if err_msg.is_empty() { "无结果" } else { &err_msg }));
        } else {
            let ms_txt = match ms {
                Some(m) if m >= 1000.0 => format!(" · {}s", (m / 1000.0).to_string()),
                Some(m) => format!(" · {}ms", m as i64),
                None => String::new(),
            };
            ui_kit::toast(&format!("已转写（{}{}）", eng_name, ms_txt));
        }
    }

    if let Some(m) = dom::qs(".mrec") {
        dom::remove(&m);
    }
    if let Some(b) = &btn {
        dom::rm_cls(b, "busy");
        dom::set_title(b, "语音输入");
    }
    V_REC.with(|c| *c.borrow_mut() = None);
}

/// 把文本插入输入框当前选区（legacy vInsertText）。
pub fn v_insert_text(text: &str) {
    let Some(ta) = ta_el() else { return };
    let start = ta.dyn_ref::<HtmlTextAreaElement>().and_then(|t| t.selection_start().ok().flatten());
    let end = ta.dyn_ref::<HtmlTextAreaElement>().and_then(|t| t.selection_end().ok().flatten());
    let has_sel = dom::active_element().as_ref() == Some(&ta) && start.is_some() && end.is_some();
    if has_sel {
        let start = start.unwrap() as usize;
        let end = end.unwrap() as usize;
        let v = dom::val(&ta);
        let new = format!("{}{}{}", v.chars().take(start).collect::<String>(), text, v.chars().skip(end).collect::<String>());
        dom::set_val(&ta, &new);
        if let Some(t) = ta.dyn_ref::<HtmlTextAreaElement>() {
            let pos = start + text.len();
            let _ = t.set_selection_start(Some(pos as u32));
            let _ = t.set_selection_end(Some(pos as u32));
        }
    } else {
        let v = dom::val(&ta);
        let sep = if !v.is_empty() && !v.chars().last().map(|c| c.is_whitespace()).unwrap_or(false) { " " } else { "" };
        dom::set_val(&ta, &format!("{}{}{}", v, sep, text));
        if let Some(t) = ta.dyn_ref::<HtmlTextAreaElement>() {
            let pos = dom::val(&ta).len();
            let _ = t.set_selection_start(Some(pos as u32));
            let _ = t.set_selection_end(Some(pos as u32));
        }
    }
    if let Ok(ev) = web_sys::Event::new("input") {
        let _ = dom::doc().dispatch_event(&ev);
    }
    dom::focus(&ta);
    fit();
}

// ------------------------------------------------------------------ 附件

fn files_from_list(list: JsValue) -> Vec<File> {
    if let Ok(f) = list.clone().dyn_into::<File>() {
        return vec![f];
    }
    let len = js_sys::Reflect::get(&list, &JsValue::from_str("length"))
        .ok()
        .and_then(|v| v.as_f64())
        .unwrap_or(0.0) as u32;
    let mut out = Vec::new();
    for i in 0..len {
        let item = js_sys::Reflect::get(&list, &JsValue::from(i)).ok();
        let item = match item {
            Some(v) => Some(v),
            None => js_sys::Reflect::get(&list, &JsValue::from_str("item"))
                .ok()
                .and_then(|f| f.dyn_into::<js_sys::Function>().ok())
                .and_then(|f| f.call1(&list, &JsValue::from(i)).ok()),
        };
        if let Some(f) = item.and_then(|v| v.dyn_into::<File>().ok()) {
            out.push(f);
        }
    }
    out
}

fn file_name(f: &File) -> String {
    js_sys::Reflect::get(f, &JsValue::from_str("name"))
        .ok()
        .and_then(|v| v.as_string())
        .unwrap_or_default()
}
fn file_size(f: &File) -> f64 {
    js_sys::Reflect::get(f, &JsValue::from_str("size"))
        .ok()
        .and_then(|v| v.as_f64())
        .unwrap_or(0.0)
}
fn file_type(f: &File) -> String {
    js_sys::Reflect::get(f, &JsValue::from_str("type"))
        .ok()
        .and_then(|v| v.as_string())
        .unwrap_or_default()
}

/**
 * 选择 / 拖入文件后先上传 POST /api/attachments?name=...，成功后把
 * {path, kind, name, size} 存进 ATTS；失败 toast 并移除（legacy addFiles）。
 * 外层同步入口，实际上传在异步任务里跑。
 */
pub fn add_files(list: JsValue) {
    let files = files_from_list(list);
    if files.is_empty() {
        return;
    }
    api::spawn(async move { add_files_async(files).await });
}

async fn add_files_async(files: Vec<File>) {
    for f in files {
        let atts = state::atts();
        if atts.len() >= 6 {
            break;
        }
        let name = file_name(&f);
        let size = file_size(&f);
        let dup = atts.iter().any(|x| util::vstr(x, "name") == name && util::vnum(x, "size", 0.0) == size);
        if dup {
            continue;
        }
        let ftype = file_type(&f);
        let att = serde_json::json!({
            "name": name,
            "size": size,
            "type": ftype,
            "path": "",
            "kind": "file",
            "loading": true,
            "url": Value::Null,
        });
        let mut atts = state::atts();
        atts.push(att.clone());
        state::set_atts(atts);
        render_atts();
        chat_run::sync();

        let qname = js_sys::encode_uri_component(&name);
        let url = format!("/api/attachments?name={}", qname);
        let init = RequestInit::new();
        init.set_method("POST");
        let headers = web_sys::Headers::new().unwrap();
        let _ = headers.set("X-Parable-Token", &api::token());
        init.set_headers(&headers);
        let f_body = f.clone();
        init.set_body(&JsValue::from(f_body));
        let upload = async {
            match JsFuture::from(dom::win().fetch_with_str_and_init(&url, &init)).await {
                Ok(r) => {
                    let res: Response = r.dyn_into().unwrap();
                    let ok = res.ok();
                    let status = res.status();
                    let tx = JsFuture::from(res.text().unwrap())
                        .await
                        .ok()
                        .and_then(|t| t.as_string())
                        .unwrap_or_default();
                    let data: Value = serde_json::from_str(&tx).unwrap_or(Value::Null);
                    let path = util::vstr(&data, "path");
                    if !ok || path.is_empty() {
                        let e = util::vstr(&data, "error");
                        Err(if e.is_empty() { format!("{} {}", status, res.status_text()) } else { e })
                    } else {
                        Ok((data, path))
                    }
                }
                Err(e) => Err(js_err(e)),
            }
        }
        .await;

        match upload {
            Ok((data, path)) => {
                let kind = util::vstr(&data, "kind");
                let kind = if kind.is_empty() { "file".to_string() } else { kind };
                let url = if kind == "image" {
                    if let Ok(u) = Url::create_object_url_with_blob(&f) {
                        OBJ_URLS.with(|o| o.borrow_mut().insert(u.clone()));
                        Value::from(u)
                    } else {
                        Value::Null
                    }
                } else {
                    Value::Null
                };
                let mut atts = state::atts();
                if let Some(a) = atts.iter_mut().find(|x| util::vstr(x, "name") == name && util::vnum(x, "size", 0.0) == size) {
                    a["path"] = Value::from(path);
                    a["kind"] = Value::from(kind);
                    a["loading"] = Value::Bool(false);
                    a["url"] = url;
                }
                state::set_atts(atts);
            }
            Err(e) => {
                let mut atts = state::atts();
                atts.retain(|x| !(util::vstr(x, "name") == name && util::vnum(x, "size", 0.0) == size));
                state::set_atts(atts);
                render_atts();
                chat_run::sync();
                ui_kit::toast(&format!("{}{}", i18n::t("att_fail"), e));
                continue;
            }
        }
        render_atts();
        chat_run::sync();
    }
}

/**
 * 释放即将被移除的消息气泡里的 blob 图片（legacy releaseFeedBlobs）。
 * 已折叠（detach 出文档）的早期轮次随 FOLD 落地后一并扫描。
 */
pub fn release_feed_blobs() {
    let Some(feed) = dom::by_id("feed") else { return };
    let imgs = dom::qsa_in(&feed, "img[src^=\"blob:\"]");
    for im in imgs {
        let Some(u) = dom::get_attr(&im, "src") else { continue };
        let _ = Url::revoke_object_url(&u);
        OBJ_URLS.with(|o| o.borrow_mut().remove(&u));
    }
}

/** 渲染 #atts 附件芯片（legacy renderAtts）。 */
pub fn render_atts() {
    let Some(el) = dom::by_id("atts") else { return };
    let atts = state::atts();
    let mut html = String::new();
    for (i, a) in atts.iter().enumerate() {
        let loading = util::vbool(a, "loading", false);
        let url = util::vstr(a, "url");
        let icon = if url.is_empty() {
            chat_msg::att_icon(&util::vstr(a, "name"))
        } else {
            "<img class=\"attimg\" alt=\"\">".to_string()
        };
        html.push_str(&format!(
            "<span class=\"att{}\">{icon}<b></b>{}<span class=\"x\" data-ax=\"{}\">×</span></span>",
            if loading { " upl" } else { "" },
            if loading { "<span class=\"upltxt\">…</span>" } else { "" },
            i,
        ));
    }
    dom::html(&el, &html);

    let chips = dom::qsa_in(&el, ".att");
    for (i, s) in chips.iter().enumerate() {
        let Some(a) = atts.get(i).cloned() else { continue };
        let name = util::vstr(&a, "name");
        let loading = util::vbool(&a, "loading", false);
        let url = util::vstr(&a, "url");
        let path = util::vstr(&a, "path");
        let size = util::vnum(&a, "size", 0.0);

        if let Some(im) = dom::qs_in(s, ".attimg") {
            let url2 = url.clone();
            api::spawn(async move {
                match image::img_load(&url2).await {
                    Ok(u) => {
                        if im.is_connected() {
                            if let Some(img) = im.dyn_ref::<HtmlImageElement>() {
                                img.set_src(&u);
                            }
                        }
                    }
                    Err(_) => dom::remove(&im),
                }
            });
        }
        if let Some(b) = dom::qs_in(s, "b") {
            let label = if loading {
                format!("{} · {}", name, i18n::t("att_uploading"))
            } else {
                name
            };
            dom::text(&b, &label);
        }
        if !url.is_empty() && !loading {
            dom::set_title(s, &i18n::t("iv_open"));
            let a2 = a.clone();
            dom::on_click(s, move |ev| {
                if dom::target_el(&ev).and_then(|t| dom::closest(&t, "[data-ax]")).is_some() {
                    return;
                }
                image::open_image(
                    vec![serde_json::json!({
                        "src": util::vstr(&a2, "url"),
                        "name": util::vstr(&a2, "name"),
                        "path": util::vstr(&a2, "path"),
                        "size": util::vnum(&a2, "size", 0.0),
                    })],
                    0,
                );
            });
        } else if !path.is_empty() && !loading {
            dom::set_title(s, &i18n::t("att_reveal"));
            dom::on_click(s, move |ev| {
                if dom::target_el(&ev).and_then(|t| dom::closest(&t, "[data-ax]")).is_none() {
                    chat_msg::reveal_file(&path);
                }
            });
        }
    }
}

// ------------------------------------------------------------------ 事件绑定

fn doc_listen<F: Fn(web_sys::Event) + 'static>(ev: &str, f: F) {
    let cb: Closure<dyn Fn(web_sys::Event)> = Closure::new(f);
    let _ = dom::doc().add_event_listener_with_callback(ev, cb.as_ref().unchecked_ref());
    DOC_HANDLERS.with(|h| h.borrow_mut().push(cb));
}

/// cmdk（@提及 / 斜杠菜单）的开关状态，归属 cmdk 模块；此处为 events.rs 预留的兼容桩。
pub fn at_open() -> bool {
    false
}
pub fn at_close() {}
pub fn sl_open() -> bool {
    false
}
pub fn sl_close() {}

pub fn init() {
    // 麦克风按钮：有录音则结束，否则开始。
    if let Some(btn) = v_btn() {
        dom::on_click0(&btn, || {
            if rec_present() {
                api::spawn(async move { v_stop().await });
            } else {
                api::spawn(async move { v_start().await });
            }
        });
    }

    // #atts 芯片 × 移除
    if let Some(el) = dom::by_id("atts") {
        dom::delegate(&el, "[data-ax]", "click", move |x, _ev| {
            let idx = dom::data(&x, "ax").parse::<usize>().unwrap_or(0);
            let mut atts = state::atts();
            if let Some(gone) = atts.get(idx).cloned() {
                let url = util::vstr(&gone, "url");
                if !url.is_empty() {
                    let _ = Url::revoke_object_url(&url);
                    OBJ_URLS.with(|o| o.borrow_mut().remove(&url));
                }
            }
            atts.remove(idx);
            state::set_atts(atts);
            render_atts();
            chat_run::sync();
        });
    }

    // 拖入文件
    doc_listen("dragover", |ev| {
        dom::prevent(&ev);
        dom::body_cls("dragging", true);
    });
    doc_listen("dragleave", |ev| {
        let rt = js_sys::Reflect::get(&ev, &JsValue::from_str("relatedTarget")).ok();
        let none = rt.map(|r| r.is_undefined() || r.is_null()).unwrap_or(true);
        if none {
            dom::body_cls("dragging", false);
        }
    });
    doc_listen("drop", |ev| {
        dom::prevent(&ev);
        dom::body_cls("dragging", false);
        let dt = js_sys::Reflect::get(&ev, &JsValue::from_str("dataTransfer")).ok();
        if let Some(dt) = dt.and_then(|d| d.dyn_into::<js_sys::Object>().ok()) {
            let files = js_sys::Reflect::get(&dt, &JsValue::from_str("files")).ok();
            if let Some(files) = files {
                let len = js_sys::Reflect::get(&files, &JsValue::from_str("length"))
                    .ok()
                    .and_then(|v| v.as_f64())
                    .unwrap_or(0.0);
                if len > 0.0 {
                    add_files(files);
                }
            }
        }
    });

    // 剪贴板图片粘贴
    if let Some(ta) = ta_el() {
        dom::on_event(&ta, "paste", |ev| {
            let cd = js_sys::Reflect::get(&ev, &JsValue::from_str("clipboardData")).ok();
            let Some(cd) = cd.and_then(|c| c.dyn_into::<js_sys::Object>().ok()) else { return };
            let items = js_sys::Reflect::get(&cd, &JsValue::from_str("items")).ok();
            let Some(items) = items else { return };
            let len = js_sys::Reflect::get(&items, &JsValue::from_str("length"))
                .ok()
                .and_then(|v| v.as_f64())
                .unwrap_or(0.0) as u32;
            let mut imgs: Vec<File> = Vec::new();
            for i in 0..len {
                let it = js_sys::Reflect::get(&items, &JsValue::from(i)).ok();
                let Some(it) = it.and_then(|v| v.dyn_into::<js_sys::Object>().ok()) else { continue };
                let kind = js_sys::Reflect::get(&it, &JsValue::from_str("kind"))
                    .ok()
                    .and_then(|v| v.as_string())
                    .unwrap_or_default();
                let itype = js_sys::Reflect::get(&it, &JsValue::from_str("type"))
                    .ok()
                    .and_then(|v| v.as_string())
                    .unwrap_or_default();
                if kind != "file" || !itype.starts_with("image/") {
                    continue;
                }
                let get_as = js_sys::Reflect::get(&it, &JsValue::from_str("getAsFile"))
                    .ok()
                    .and_then(|f| f.dyn_into::<js_sys::Function>().ok());
                let Some(get_as) = get_as else { continue };
                let Ok(fv) = get_as.call0(&it) else { continue };
                let Ok(f) = fv.dyn_into::<File>() else { continue };
                // 剪贴板截图通常叫 image.png：补时间戳避免同名去重误伤
                let fname = file_name(&f);
                let generic = fname.is_empty() || regex_like_image(&fname);
                if generic {
                    let ext = itype.split('/').nth(1).unwrap_or("png").replace("jpeg", "jpg");
                    let new_name = format!("paste-{}.{}", dom::now_ms() as i64, ext);
                    if let Ok(renamed) = File::new_with_blob_sequence(&js_sys::Array::of1(&JsValue::from(f.clone())), &new_name) {
                        imgs.push(renamed);
                    } else {
                        imgs.push(f);
                    }
                } else {
                    imgs.push(f);
                }
            }
            if !imgs.is_empty() {
                dom::prevent(&ev);
                let arr = js_sys::Array::new();
                for f in imgs {
                    arr.push(&f);
                }
                add_files(arr.into());
            }
        });
    }
}

fn regex_like_image(name: &str) -> bool {
    let n = name.to_lowercase();
    n == "image.png" || n == "image.jpg" || n == "image.jpeg" || n == "image.gif" || n == "image.webp"
}
