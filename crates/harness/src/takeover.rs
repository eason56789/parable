//! OS 级桌面接管的确认闸门与指示状态。
//!
//! `desktop_*` 工具（GDI 截屏 + UIA 读屏 + SendInput 真实注入鼠标键盘）是
//! 全应用权限最大的一组工具：模型一旦调用，就是在操作用户的整台电脑。
//! 通用逐次授权（PermissionBroker）只回答"这一个操作能不能做"，回答不了
//! "Parable 正在接管你的电脑"这个整体语义。本模块补上第二层：
//!
//! - **确认框**：本轮第一次 desktop 调用时（且设置未预允许）发
//!   `takeover.request` 事件并阻塞等待用户在前端弹窗点「是 / 否 / 记住」，
//!   与 PermissionBroker::request 同款 oneshot/广播 + 300s 超时模式；
//! - **指示器**：批准后发布 `takeover.active {active:true}`，桌面壳订阅该
//!   事件显示全屏覆盖窗（屏幕四边彩光 + 顶部胶囊），turn 结束/中断时回
//!   `false` 收起。
//!
//! 作用域刻意是"本轮"（session → turn）：勾了「记住我的选择」或设置开了
//! 预允许才跨轮生效；否则每个新 turn 都重新确认——接管是高权限动作，
//! 默认宁可多问一次。

use crate::config::Config;
use crate::event::EventHub;
use crate::tools::ToolCtx;
use crate::HarnessError;
use serde_json::json;
use std::collections::HashMap;
use std::sync::{Arc, Mutex as StdMutex};
use tokio::sync::broadcast;

/// 未应答超时：与 PermissionBroker 一致。超时按拒绝处理，绝不让模型在
/// 无人应答时悄悄接管。
const ASK_TIMEOUT_SECS: u64 = 300;

/// 接管结束后覆盖窗的显示宽限：前端先播「接管结束，5s 后退出」，
/// 到点才让窗口消失。壳层按同一条事件里的 graceMs 延时隐藏。
pub const END_GRACE_SECS: u64 = 5;

#[derive(Default)]
struct GateInner {
    /// 会话 → 已批准的 turn id。同轮内后续 desktop 调用不再询问；
    /// end_turn / interrupt 清除后，下一个 turn 重新确认。
    granted: HashMap<String, String>,
    /// 挂起的确认请求。call_id 为键：同一轮的并行 desktop 调用共享同一个
    /// broadcast 应答（先到者建、后到者订），任一会话一条请求互不串扰。
    pending: HashMap<String, PendingTakeover>,
    /// 覆盖窗当前是否显示（全局单实例）。由 granted 是否非空推导，
    /// 存一份布尔避免每次 end_turn 都发事件。
    active: bool,
    /// 最近一次 step 的文字。供 /api/takeover/state 轮询兜底使用
    ///（隐藏窗口期间 SSE 可能漏事件，轮询要能补回当前这一步）。
    current_step: String,
}

struct PendingTakeover {
    tx: broadcast::Sender<bool>,
    session_id: String,
}

/// 接管闸门。挂在 [`crate::desktop::DesktopBridge`] 上（ToolCtx 已带
/// desktop 句柄，不必再给 ToolCtx 加字段），server 与桌面壳通过
/// AppState 的 agent 运行时共享同一个 Arc。
pub struct TakeoverGate {
    hub: EventHub,
    inner: StdMutex<GateInner>,
}

impl TakeoverGate {
    pub fn new(hub: EventHub) -> Self {
        Self {
            hub,
            inner: StdMutex::new(GateInner::default()),
        }
    }

    /// desktop_* 工具的统一入口：预允许 → 本轮已批准 → 弹窗询问。
    /// 通过返回 Ok；拒绝/超时返回 Err（工具报错，模型如实转告用户）。
    pub async fn ensure(&self, ctx: &ToolCtx) -> Result<(), HarnessError> {
        // 1) 设置里的预允许（或确认框勾「记住」后写入的同一字段）：
        //    直接放行，但要保证指示器亮着。
        let pre_allow = match ctx.config.as_ref() {
            Some(cfg) => cfg.read().await.desktop_takeover_allowed,
            None => false,
        };
        if pre_allow {
            self.activate(&ctx.session_id);
            return Ok(());
        }
        // 2) 本轮已批准过。
        {
            let g = self.inner.lock().unwrap_or_else(|p| p.into_inner());
            if g.granted.get(&ctx.session_id).map(|t| t == &ctx.turn_id)
                == Some(true)
            {
                drop(g);
                // 已批准 ≠ 指示器一定亮着：`activate` 是幂等的「亮→暗」转变
                // 才发事件，中途若因别的原因熄灭（上一轮 end_turn 收尾、
                // 壳层窗口丢失），这里必须补亮一次 —— 硬要求是「任何一次
                // desktop 操作期间都必须有边缘框」，不能因为走了快捷分支就跳过。
                self.activate(&ctx.session_id);
                return Ok(());
            }
        }
        // 3) 挂起询问。先检查是否已有同 call 的 pending（重入/重试），
        //    否则注册新请求并广播事件。
        let mut rx = {
            let mut g = self.inner.lock().unwrap_or_else(|p| p.into_inner());
            if let Some(tx) = g.pending.get(&ctx.call_id).map(|p| p.tx.clone()) {
                tx.subscribe()
            } else {
                let (tx, _) = broadcast::channel(8);
                g.pending.insert(
                    ctx.call_id.clone(),
                    PendingTakeover {
                        tx: tx.clone(),
                        session_id: ctx.session_id.clone(),
                    },
                );
                drop(g);
                self.hub.publish(
                    &ctx.session_id,
                    "takeover.request",
                    json!({
                        "callId": ctx.call_id,
                        "tool": "desktop",
                    }),
                );
                tx.subscribe()
            }
        };
        // 阻塞等待用户决策；超时与通道关闭（turn 结束清理）都按拒绝处理。
        let granted = tokio::select! {
            res = rx.recv() => matches!(res, Ok(true)),
            _ = tokio::time::sleep(std::time::Duration::from_secs(ASK_TIMEOUT_SECS)) => false,
        };
        // 清理自己的 pending（answer 已移除时这里是 no-op）。
        self.inner
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .pending
            .remove(&ctx.call_id);
        if !granted {
            return Err(HarnessError::Tool(
                "用户未允许 Parable 接管电脑（拒绝或超时未应答）".into(),
            ));
        }
        // 记入本轮批准并点亮指示器。
        self.inner
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .granted
            .insert(ctx.session_id.clone(), ctx.turn_id.clone());
        self.activate(&ctx.session_id);
        Ok(())
    }

    /// HTTP 层应答挂起请求。decision ∈ "allow" | "remember" | "deny"；
    /// 返回是否存在该请求。remember 的配置持久化由 server 侧完成（它持有
    /// config 句柄），这里只负责唤醒等待者。
    pub fn answer(&self, call_id: &str, decision: &str) -> bool {
        let granted = matches!(decision, "allow" | "remember");
        let tx = self
            .inner
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .pending
            .remove(call_id)
            .map(|p| p.tx);
        match tx {
            Some(tx) => tx.send(granted).is_ok(),
            None => false,
        }
    }

    /// turn 收尾（run_turn 统一出口与 interrupt 都会调）：清本会话的本轮
    /// 批准与挂起请求；全部会话都结束后收回指示器。挂起等待者的广播发送端
    /// 随条目 drop → recv 返回 Closed → 按拒绝收尾。
    pub fn end_turn(&self, session_id: &str) {
        let (still_active, others_live) = {
            let mut g = self.inner.lock().unwrap_or_else(|p| p.into_inner());
            g.granted.remove(session_id);
            let stale: Vec<String> = g
                .pending
                .iter()
                .filter(|(_, p)| p.session_id == session_id)
                .map(|(k, _)| k.clone())
                .collect();
            for k in stale {
                g.pending.remove(&k);
            }
            (g.active, !g.granted.is_empty())
        };
        // 还有别的会话在接管：指示器不能熄（多会话并行时以任一会话为准）。
        if still_active && !others_live {
            self.announce_end(session_id, END_GRACE_SECS);
        }
    }

    /// 最近一次步骤文字（轮询兜底用）。
    pub fn current_step(&self) -> String {
        self.inner
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .current_step
            .clone()
    }

    /// `takeover.active` 当前状态（桌面壳恢复用）。
    pub fn is_active(&self) -> bool {
        self.inner
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .active
    }

    /// 当前挂起的确认请求（GET /api/pending 断线恢复）。
    pub fn pending_list(&self) -> Vec<serde_json::Value> {
        let g = self.inner.lock().unwrap_or_else(|p| p.into_inner());
        let mut out: Vec<serde_json::Value> = g
            .pending
            .iter()
            .map(|(id, p)| {
                json!({
                    "id": id,
                    "sessionId": p.session_id,
                })
            })
            .collect();
        out.sort_by(|a, b| {
            a.get("id")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .cmp(b.get("id").and_then(|v| v.as_str()).unwrap_or(""))
        });
        out
    }

    /// 点亮指示器（幂等）：只在 亮→暗 转变时发事件。
    fn activate(&self, session_id: &str) {
        let turn_on = {
            let mut g = self.inner.lock().unwrap_or_else(|p| p.into_inner());
            let on = !g.active;
            if on {
                g.active = true;
            }
            on
        };
        if turn_on {
            self.hub
                .publish(session_id, "takeover.active", json!({"active": true}));
        }
    }

    /// 一次 desktop 调用开始时通知指示器「本步在干什么」。
    ///
    /// 模型给 `summary`（≤10 字）就原样用；没给则退回工具的短中文名。
    /// 前端 overlay 页收到 `takeover.step` 后做文字切换动画（旧字模糊左移、
    /// 新字从右侧进入），所以这里只做长度截断，不在这里拼长句。
    pub fn step(&self, session_id: &str, tool: &str, args: &serde_json::Value) {
        // 兜底：step 是每次 desktop 调用的必经点（在 ensure 通过之后），
        // 而「任何一次操作期间都必须有边缘框」是硬要求。若这里发现已熄，
        // 补亮一次而不是静默跳过 —— 之前的实现直接 return，于是只要
        // activate 因任何原因没走到，整个操作过程就完全没有指示器。
        if !self.is_active() {
            self.activate(session_id);
        }
        let given = args
            .get("summary")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .trim()
            .to_string();
        let label = if given.is_empty() {
            short_tool_label(tool).to_string()
        } else {
            truncate_chars(&given, 10)
        };
        if label.is_empty() {
            return;
        }
        self.inner
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .current_step = label.clone();
        self.hub.publish(
            session_id,
            "takeover.step",
            json!({"step": label, "tool": tool}),
        );
    }

    /// 接管收尾：发 `takeover.ended` 带上倒计时秒数，壳层据此延时隐藏覆盖窗
    /// （前端先播「接管结束，5s 后退出」，5 秒后窗口才消失）。
    pub fn announce_end(&self, session_id: &str, grace_secs: u64) {
        let was_active = {
            let mut g = self.inner.lock().unwrap_or_else(|p| p.into_inner());
            let was = g.active;
            g.active = false;
            was
        };
        if !was_active {
            return;
        }
        self.hub.publish(
            session_id,
            "takeover.ended",
            json!({"graceMs": grace_secs * 1000}),
        );
        // 兼容旧前端：active=false 仍发一条（overlay 页以 ended 为准，二者
        // 都幂等，重复收不会出事）。
        self.hub
            .publish(session_id, "takeover.active", json!({"active": false}));
    }
}

/// 工具名 → 指示器上的短中文标签（模型没给 summary 时的兜底）。
fn short_tool_label(tool: &str) -> &'static str {
    match tool {
        "desktop_snapshot" => "读取屏幕",
        "desktop_screenshot" => "截屏",
        "desktop_extract" => "读取内容",
        "desktop_click" => "点击",
        "desktop_type" => "输入文字",
        "desktop_key" => "按键",
        "desktop_scroll" => "滚动",
        "desktop_drag" => "拖拽",
        "desktop_window" => "操作窗口",
        _ => "操作电脑",
    }
}

/// 按「字符」截断（中文一个字算一个），超长补省略号。
fn truncate_chars(s: &str, max: usize) -> String {
    let mut out = String::new();
    for (i, c) in s.chars().enumerate() {
        if i >= max {
            out.push('…');
            break;
        }
        out.push(c);
    }
    out
}

/// remember 决策的配置落盘（server 的 answer handler 调用）：写
/// `desktop_takeover_allowed = true` 并持久化到 config.toml。先落盘再
/// 唤醒等待者（handler 里按此顺序调用），保证下一个 desktop 调用读到的
/// 就是已允许。
pub async fn persist_remember(config: &std::sync::Arc<tokio::sync::RwLock<Config>>) {
    let mut c = config.write().await;
    c.desktop_takeover_allowed = true;
    if let Err(e) = c.save() {
        tracing::error!("接管「记住我的选择」持久化失败: {e}");
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tools::ToolCtx;
    use std::path::PathBuf;
    use std::sync::Arc;
    use tokio::sync::RwLock;

    fn test_ctx(call: &str, turn: &str, cfg: Option<Arc<RwLock<Config>>>) -> ToolCtx {
        ToolCtx {
            workspace: PathBuf::from("."),
            permission_mode: "ws".into(),
            plan_mode: false,
            broker: Arc::new(crate::permission::PermissionBroker::new(
                crate::event::EventHub::new(),
            )),
            questions: Arc::new(crate::agent::QuestionBroker::new()),
            hub: crate::event::EventHub::new(),
            session_id: "sess-tk".into(),
            call_id: call.into(),
            schedule: None,
            subagents: None,
            store: Arc::new(crate::session::SessionStore::new()),
            runtime: None,
            search_key: String::new(),
            anysearch_key: String::new(),
            search_providers: Vec::new(),
            search_pref: "auto".into(),
            computer: None,
            desktop: None,
            ask_timeout_ms: 0,
            hooks: Arc::new(Vec::new()),
            checkpoint: None,
            turn_id: turn.into(),
            mcp: None,
            config: cfg,
            terms: None,
        }
    }

    /// 建闸门 + 预订 hub。用 broadcast 的 try_recv 同步取事件，避免转发
    /// 任务还没被调度导致的竞态。
    fn gate_with_events() -> (
        Arc<TakeoverGate>,
        tokio::sync::broadcast::Receiver<crate::event::Event>,
    ) {
        let hub = crate::event::EventHub::new();
        let rx = hub.subscribe();
        (Arc::new(TakeoverGate::new(hub)), rx)
    }

    #[tokio::test]
    async fn pre_allow_passes_and_lights_indicator() {
        let mut cfg = Config::default();
        cfg.desktop_takeover_allowed = true;
        let cfg = Arc::new(RwLock::new(cfg));
        let (gate, mut rx) = gate_with_events();
        gate.ensure(&test_ctx("c1", "t1", Some(cfg.clone())))
            .await
            .expect("pre-allow must pass");
        assert!(gate.is_active(), "indicator must be on");
        let got = drain(&mut rx);
        assert!(
            got.iter().any(|(k, _)| k == "takeover.active"),
            "activate must publish takeover.active, got {got:?}"
        );
        // 幂等：第二次不再重复发事件。
        gate.ensure(&test_ctx("c2", "t2", Some(cfg))).await.unwrap();
        let more = drain(&mut rx);
        assert_eq!(more.len(), 0, "activate must be idempotent, got {more:?}");
    }

    #[tokio::test]
    async fn deny_returns_err_and_clears_pending() {
        let (gate, _events) = gate_with_events();
        let ctx = test_ctx("c1", "t1", None);
        let waiter = {
            let gate = Arc::clone(&gate);
            tokio::spawn(async move { gate.ensure(&ctx).await })
        };
        // 等待 pending 出现（ensure 先注册再阻塞）。
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        assert_eq!(gate.pending_list().len(), 1);
        assert!(gate.answer("c1", "deny"));
        let res = waiter.await.unwrap();
        assert!(res.is_err(), "deny must surface as tool error");
        assert!(gate.pending_list().is_empty());
        assert!(!gate.is_active(), "deny must not light the indicator");
    }

    /// 把 receiver 里已缓冲的事件同步取空。
    fn drain(rx: &mut tokio::sync::broadcast::Receiver<crate::event::Event>) -> Vec<(String, String)> {
        let mut out = Vec::new();
        while let Ok(ev) = rx.try_recv() {
            out.push((ev.kind.clone(), ev.session_id.clone()));
        }
        out
    }

    #[tokio::test]
    async fn allow_grants_rest_of_turn_then_resets() {
        let (gate, mut rx) = gate_with_events();
        let ctx = test_ctx("c1", "t1", None);
        let waiter = {
            let gate = Arc::clone(&gate);
            tokio::spawn(async move { gate.ensure(&ctx).await })
        };
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        assert!(gate.answer("c1", "allow"));
        waiter.await.unwrap().expect("allow must pass");
        assert!(gate.is_active());
        // 同轮第二个调用：不询问、不新增 pending、不发事件。
        gate.ensure(&test_ctx("c2", "t1", None)).await.unwrap();
        assert!(gate.pending_list().is_empty());
        // end_turn：复位，指示器熄灭。
        gate.end_turn("sess-tk");
        assert!(!gate.is_active());
        let got = drain(&mut rx);
        assert!(got.iter().any(|(k, _)| k == "takeover.request"), "got {got:?}");
        assert!(got.iter().any(|(k, _)| k == "takeover.active"), "got {got:?}");
        // 新一轮：重新询问。
        let ctx3 = test_ctx("c3", "t2", None);
        let w3 = {
            let gate = Arc::clone(&gate);
            tokio::spawn(async move { gate.ensure(&ctx3).await })
        };
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        assert_eq!(gate.pending_list().len(), 1, "new turn must ask again");
        gate.answer("c3", "deny");
        assert!(w3.await.unwrap().is_err());
    }

    #[tokio::test]
    async fn end_turn_denies_still_pending_waiters() {
        let (gate, _events) = gate_with_events();
        let ctx = test_ctx("c1", "t1", None);
        let waiter = {
            let gate = Arc::clone(&gate);
            tokio::spawn(async move { gate.ensure(&ctx).await })
        };
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        // turn 被打断：pending 随 end_turn 清理，等待者按拒绝收尾。
        gate.end_turn("sess-tk");
        let res = waiter.await.unwrap();
        assert!(res.is_err());
        assert!(gate.pending_list().is_empty());
    }

    #[tokio::test]
    async fn step_publishes_summary_capped_to_ten_chars() {
        let mut cfg = Config::default();
        cfg.desktop_takeover_allowed = true;
        let cfg = Arc::new(RwLock::new(cfg));
        let (gate, mut rx) = gate_with_events();
        gate.ensure(&test_ctx("c1", "t1", Some(cfg))).await.unwrap();
        let _ = drain(&mut rx);

        // 模型给的短摘要原样透传。
        gate.step("sess-tk", "desktop_click", &json!({"summary": "点播放按钮"}));
        // 超长摘要按字符截断到 10 + 省略号。
        gate.step(
            "sess-tk",
            "desktop_type",
            &json!({"summary": "在搜索框里输入一首很长很长的歌名"}),
        );
        // 没给摘要 → 工具名兜底。
        gate.step("sess-tk", "desktop_snapshot", &json!({}));

        let evs: Vec<_> = drain(&mut rx)
            .into_iter()
            .filter(|(k, _)| k == "takeover.step")
            .collect();
        assert_eq!(evs.len(), 3, "three step events expected");
        // 截断口径：前 10 个字符 + 省略号（中文按字计）。
        assert_eq!(truncate_chars("在搜索框里输入一首很长很长的歌名", 10), "在搜索框里输入一首很…");
        // 不超长时原样返回，不补省略号。
        assert_eq!(truncate_chars("点播放按钮", 10), "点播放按钮");
        assert_eq!(short_tool_label("desktop_snapshot"), "读取屏幕");
    }

    /// 语义已反转：step 不再「未激活就静默跳过」，而是**补亮后再推**。
    /// 硬要求是「任何 desktop 操作期间都要有边缘框」，静默跳过会让
    /// 指示器因任何意外熄灭而长期缺位。
    #[tokio::test]
    async fn step_lights_indicator_and_pushes_label() {
        let (gate, mut rx) = gate_with_events();
        gate.step("sess-tk", "desktop_click", &json!({"summary": "点击"}));
        assert!(gate.is_active(), "step must light the indicator");
        let got = drain(&mut rx);
        assert!(got.iter().any(|(k, _)| k == "takeover.active"), "got {got:?}");
        assert!(got.iter().any(|(k, _)| k == "takeover.step"), "got {got:?}");
    }

    #[tokio::test]
    async fn announce_end_emits_ended_with_grace() {
        let mut cfg = Config::default();
        cfg.desktop_takeover_allowed = true;
        let (gate, mut rx) = gate_with_events();
        let cfg = Arc::new(RwLock::new(cfg));
        gate.ensure(&test_ctx("c1", "t1", Some(cfg))).await.unwrap();
        let _ = drain(&mut rx);
        gate.announce_end("sess-tk", END_GRACE_SECS);
        assert!(!gate.is_active());
        let got = drain(&mut rx);
        assert!(
            got.iter().any(|(k, _)| k == "takeover.ended"),
            "ended event expected, got {got:?}"
        );
        // 再次收尾不重复播（已经熄灭）。
        gate.announce_end("sess-tk", END_GRACE_SECS);
        assert!(drain(&mut rx).is_empty());
    }

    /// 硬要求：任何一次 desktop 操作期间都必须有边缘框。
    /// 覆盖「走快捷分支时不点亮」的回归 —— 曾经 granted 命中就直接 return，
    /// 指示器若是熄的就一直熄着。
    #[tokio::test]
    async fn granted_fast_path_still_lights_indicator() {
        let mut cfg = Config::default();
        cfg.desktop_takeover_allowed = true;
        let (gate, mut rx) = gate_with_events();
        let cfg = Arc::new(RwLock::new(cfg));
        let ctx = test_ctx("c1", "t1", Some(cfg));
        gate.ensure(&ctx).await.unwrap();
        assert!(gate.is_active());
        // 人为熄灭（模拟 end_turn 收尾后又来了同轮操作 / 壳层窗口丢失）
        {
            let mut g = gate.inner.lock().unwrap_or_else(|p| p.into_inner());
            g.active = false;
        }
        let _ = drain(&mut rx);
        // 同轮再次 ensure：命中「已批准」快捷分支，也必须重新点亮
        gate.ensure(&ctx).await.unwrap();
        assert!(gate.is_active(), "fast path must re-light the indicator");
        let got = drain(&mut rx);
        assert!(
            got.iter().any(|(k, _)| k == "takeover.active"),
            "re-activation must publish takeover.active: {got:?}"
        );
    }

    /// step 是每次 desktop 调用的必经点：即使激活状态被意外清掉，
    /// 也必须补亮而不是静默跳过。
    #[tokio::test]
    async fn step_relights_indicator_when_off() {
        let mut cfg = Config::default();
        cfg.desktop_takeover_allowed = true;
        let (gate, mut rx) = gate_with_events();
        let cfg = Arc::new(RwLock::new(cfg));
        gate.ensure(&test_ctx("c1", "t1", Some(cfg))).await.unwrap();
        {
            let mut g = gate.inner.lock().unwrap_or_else(|p| p.into_inner());
            g.active = false;
        }
        let _ = drain(&mut rx);
        gate.step("sess-tk", "desktop_click", &json!({"summary": "点击"}));
        assert!(gate.is_active(), "step must re-light the indicator");
        let got = drain(&mut rx);
        assert!(got.iter().any(|(k, _)| k == "takeover.active"), "got {got:?}");
        assert!(got.iter().any(|(k, _)| k == "takeover.step"), "got {got:?}");
    }

    #[tokio::test]
    async fn pending_list_roundtrips_session_scoping() {        let (gate, _events) = gate_with_events();
        let ctx = test_ctx("c1", "t1", None);
        let waiter = {
            let gate = Arc::clone(&gate);
            tokio::spawn(async move { gate.ensure(&ctx).await })
        };
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        let list = gate.pending_list();
        assert_eq!(list.len(), 1);
        assert_eq!(list[0]["id"], "c1");
        assert_eq!(list[0]["sessionId"], "sess-tk");
        gate.answer("c1", "remember"); // 真正的落盘在 server 侧，这里只验证唤醒
        waiter.await.unwrap().unwrap();
    }
}
