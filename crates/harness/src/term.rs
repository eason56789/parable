//! Background terminal sessions.
//!
//! The side-pane terminal runs one command synchronously; the top-right dock
//! needs *background* jobs that keep running while the user chats and can be
//! inspected, cancelled and re-listed after a reconnect. This module owns that
//! registry:
//!
//! - `POST /api/term/start` spawns the command and returns immediately.
//! - live stdout rides the existing `tool.progress` SSE events (keyed by
//!   `callId`), so a client that was connected the whole time needs no polling.
//! - `/api/term/list` restores the list after a refresh or a new tab.
//! - `/api/term/kill` aborts the task; the child is killed on drop.
//!
//! Jobs are user-typed commands, not model proposals, so they do not go
//! through the permission gateway — same rule as the side-pane terminal.

use crate::error::HarnessError;
use crate::event::{now_ms, EventHub};
use serde::Serialize;
use serde_json::json;
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, OnceLock};
use tokio::sync::Mutex;

/// Keep at most this many finished jobs around; running ones are never pruned.
const MAX_JOBS: usize = 40;
/// B-36：运行中后台终端的硬上限（MAX_JOBS 只约束已结束任务的留存）。
const MAX_RUNNING: usize = 16;
/// Only the tail of the output is kept in the registry (SSE already streamed
/// the whole thing live).
const MAX_TAIL: usize = 24_000;
/// Hard ceiling for one command. The shell tool enforces it and kills the
/// whole process tree on expiry.
const TERM_TIMEOUT_MS: u64 = 600_000;

#[derive(Clone, Debug, Serialize)]
pub struct TermJob {
    pub id: String,
    pub call_id: String,
    /// 归属会话。用户手动起的终端为空串，`bash(background:true)` 起的是会话 id
    /// ——只有后者结束后要回填一条通知给模型。
    pub session_id: String,
    pub command: String,
    pub cwd: String,
    /// `running` | `exited` | `killed`
    pub status: String,
    pub exit: Option<i32>,
    pub started_at: u64,
    pub ended_at: Option<u64>,
    /// Tail of stdout+stderr, for clients that attach after the fact.
    pub output: String,
    /// `user`（右上角终端面板手敲）| `agent`（模型用 background 起的）
    pub origin: String,
    /// 磁盘日志路径（agent 后台任务才有）：中途想看得去读这个文件。
    pub log_path: Option<String>,
}

/// 一个跑完的后台任务，等模型在下一次步骤边界读取。
///
/// 后台执行是「异步的一条命令」：工具调用早就返回了，命令却在之后某个时刻
/// 才结束。ZCode 的做法是命令结束后回填一条通知到对话里（模型据此决定
/// 要不要看输出、要不要继续）。这里用同样的语义，`text` 就是那条通知的正文。
#[derive(Clone, Debug, Serialize)]
pub struct Completion {
    pub id: String,
    pub session_id: String,
    pub command: String,
    pub exit: i32,
    pub ok: bool,
    pub duration_ms: u64,
    pub log_path: Option<String>,
    /// 输出尾部（已剥控制字符），随通知一起给模型，免得它为几行输出再读一次盘。
    pub tail: String,
    pub text: String,
}

#[derive(Default)]
struct Inner {
    jobs: HashMap<String, TermJob>,
    handles: HashMap<String, tokio::task::JoinHandle<()>>,
    order: Vec<String>,
    /// 会话 id → 待回填给模型的通知队列（模型下一次步骤边界消费）。
    completions: HashMap<String, Vec<Completion>>,
}

#[derive(Clone, Default)]
pub struct TerminalRegistry {
    inner: Arc<Mutex<Inner>>,
}

fn short_id() -> String {
    let raw = uuid::Uuid::new_v4().simple().to_string();
    format!("term_{}", &raw[..10])
}

/// 后台任务 id：`exec_<uuid>`，与 ZCode 的 `exec_` 前缀保持一致，
/// 方便用户/模型在日志、面板、错误信息之间对上同一个任务。
fn exec_id() -> String {
    format!("exec_{}", uuid::Uuid::new_v4())
}

/// 本进程后台日志的根目录：`<temp>/parable-bash-<随机>`。
/// 随机后缀只算一次 —— 同一次运行的任务都落在同一个根下面，
/// 重启后换一个新的，旧文件由系统临时目录自行回收。
fn log_root() -> &'static PathBuf {
    static ROOT: OnceLock<PathBuf> = OnceLock::new();
    ROOT.get_or_init(|| {
        let raw = uuid::Uuid::new_v4().simple().to_string();
        std::env::temp_dir().join(format!("parable-bash-{}", &raw[..6]))
    })
}

/// 会话 id 进目录名前先消毒：id 里可能有 `/`、`\`、`:`（Windows 设备名），
/// 直接拼路径会写到日志根外面去。
fn safe_segment(s: &str) -> String {
    let cleaned: String = s
        .chars()
        .map(|c| match c {
            'a'..='z' | 'A'..='Z' | '0'..='9' | '-' | '_' => c,
            _ => '_',
        })
        .collect();
    if cleaned.is_empty() {
        "session".to_string()
    } else {
        cleaned.chars().take(64).collect()
    }
}

/// `bash(background:true)` 的输出文件路径。
///
/// `<root>/<session>/<callId>-stdout.log` — 与 ZCode 的落盘结构一致：按会话
/// 分目录，按工具调用 id 命名，一个调用一个文件，重跑不会互相覆盖。
pub fn agent_log_path(session_id: &str, call_id: &str) -> PathBuf {
    log_root()
        .join(safe_segment(session_id))
        .join(format!("{}-stdout.log", safe_segment(call_id)))
}

/// B-37：剥离子进程输出里的 ANSI 转义序列与 C0/C1 控制字符（仅保留 `\n`、`\t`），
/// 避免终端模拟器被注入光标移动/清屏/OSC 链接等序列。
fn sanitize_controls(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut skip_seq = false;
    for c in s.chars() {
        if skip_seq {
            let code = c as u32;
            // CSI/转义序列以 0x40–0x7E 的终结字节结束。
            if (0x40..=0x7E).contains(&code) {
                skip_seq = false;
            }
            continue;
        }
        let code = c as u32;
        match c {
            '\u{1B}' => skip_seq = true,
            '\n' | '\t' => out.push(c),
            c if code < 0x20 || c == '\u{7F}' || (0x80..=0x9F).contains(&code) => {}
            _ => out.push(c),
        }
    }
    out
}

fn tail(s: &str) -> String {
    let s = sanitize_controls(s);
    if s.chars().count() <= MAX_TAIL {
        return s.to_string();
    }
    let skip = s.chars().count() - MAX_TAIL;
    s.chars().skip(skip).collect()
}

/// 完成通知的正文（模型看到的那段话）。
///
/// 结构照 ZCode 的 `<task-notification>`：一句话说清「哪个任务、退出码、
/// 跑了多久」，给出日志路径（想细看就去读），再附已收尾巴的最后若干行
/// ——大多数场景看完这几行就够，不必为一次回填再读一遍盘。
fn format_completion(
    command: &str,
    id: &str,
    exit: i32,
    duration_ms: u64,
    log_path: Option<&str>,
    tail_out: &str,
) -> String {
    let secs = duration_ms as f64 / 1000.0;
    let dur = if secs >= 60.0 {
        format!("{:.0}m{:.0}s", (secs / 60.0).floor(), secs % 60.0)
    } else {
        format!("{secs:.1}s")
    };
    let mut out = String::new();
    out.push_str("<task-notification>\n");
    out.push_str(&format!(
        "Background command {id} finished with exit code {exit} after {dur}.\n"
    ));
    out.push_str(&format!("Command: {}\n", command.trim()));
    if let Some(p) = log_path {
        out.push_str(&format!("Full output: {p}\n"));
    }
    let tail_lines: Vec<&str> = tail_out
        .lines()
        .filter(|l| !l.trim().is_empty())
        .collect();
    if tail_lines.is_empty() {
        out.push_str("Output: (no output)\n");
    } else {
        const SHOW: usize = 40;
        let start = tail_lines.len().saturating_sub(SHOW);
        out.push_str("Last output lines:\n");
        if start > 0 {
            out.push_str(&format!("… ({start} earlier lines omitted)\n"));
        }
        for l in &tail_lines[start..] {
            out.push_str(l);
            out.push('\n');
        }
    }
    // 唤醒轮的回答要短：这条通知本身已经被界面渲染成一行居中提示，
    // 模型再把退出码、耗时、日志路径复述一遍就是重复（用户实测嫌长）。
    out.push_str("Reply to the user in one short sentence; do not restate the command, exit code or log path.\n");
    out.push_str("</task-notification>");
    out
}

impl TerminalRegistry {
    pub fn new() -> Self {
        Self::default()
    }

    /// Spawn a command and return the job id immediately.
    pub async fn start(
        &self,
        hub: EventHub,
        cwd: PathBuf,
        command: String,
    ) -> Result<TermJob, HarnessError> {
        let id = short_id();
        self.start_with(hub, cwd, command, String::new(), id.clone(), id, "user", false)
            .await
    }
    /// `bash(background:true)`：模型起的后台命令。
    ///
    /// 与用户手敲的终端相比只有三点不同，其余（并发上限、kill 语义、输出
    /// 流）完全共用：
    /// 1. id 是 `exec_<uuid>`；
    /// 2. 输出额外落盘到 `agent_log_path(...)`，模型可以中途 Read；
    /// 3. 结束时往该会话的完成队列里塞一条通知，模型在下一个步骤边界读到
    ///    ——「命令在后台跑，本轮不阻塞，跑完会告诉你」这套语义靠的就是它。
    pub async fn start_agent(
        &self,
        hub: EventHub,
        cwd: PathBuf,
        command: String,
        session_id: &str,
        call_id: &str,
    ) -> Result<TermJob, HarnessError> {
        let id = exec_id();
        // 日志文件名用工具调用 id（ZCode 同款：`<callId>-stdout.log`），
        // 这样日志、SSE、会话记录里的 callId 三处能对上同一个调用。
        let call = if call_id.trim().is_empty() {
            id.clone()
        } else {
            call_id.to_string()
        };
        self.start_with(
            hub,
            cwd,
            command,
            session_id.to_string(),
            id,
            call,
            "agent",
            true,
        )
        .await
    }

    #[allow(clippy::too_many_arguments)]
    async fn start_with(
        &self,
        hub: EventHub,
        cwd: PathBuf,
        command: String,
        session_id: String,
        id: String,
        call_id: String,
        origin: &'static str,
        with_log: bool,
    ) -> Result<TermJob, HarnessError> {
        // B-36：运行中任务也设硬上限，避免无限挂子进程。
        {
            let inner = self.inner.lock().await;
            let running = inner
                .jobs
                .values()
                .filter(|j| j.status == "running")
                .count();
            if running >= MAX_RUNNING {
                return Err(HarnessError::Tool(format!(
                    "运行中的后台终端已达上限 {MAX_RUNNING}，请先结束部分任务"
                )));
            }
        }
        let call_id = call_id;
        let log_path = if with_log {
            Some(agent_log_path(&session_id, &call_id))
        } else {
            None
        };
        let job = TermJob {
            id: id.clone(),
            call_id: call_id.clone(),
            session_id: session_id.clone(),
            command: command.clone(),
            cwd: cwd.display().to_string(),
            status: "running".into(),
            exit: None,
            started_at: now_ms(),
            ended_at: None,
            output: String::new(),
            origin: origin.to_string(),
            log_path: log_path.as_ref().map(|p| p.display().to_string()),
        };
        hub.publish(
            &session_id,
            "term.start",
            json!({
                "id": id, "callId": call_id, "command": command,
                "cwd": cwd.display().to_string(), "at": job.started_at,
                "origin": origin,
                "sessionId": session_id,
                "logPath": job.log_path,
            }),
        );

        let reg = self.clone();
        let hub2 = hub.clone();
        let jid = id.clone();
        let cid = call_id.clone();
        let cmd = command.clone();
        let sid = session_id.clone();
        let log = log_path.clone();
        let handle = tokio::spawn(async move {
            // 后台任务的输出同时进 SSE（面板可见）和磁盘（模型可 Read）。
            let res = crate::tools::shell::bash_logged(
                &cmd,
                &cwd,
                TERM_TIMEOUT_MS,
                &hub2,
                "",
                &cid,
                "",
                log.as_deref(),
            )
            .await;
            let (exit, stdout, ok) = match res {
                Ok(out) => match &out.display {
                    crate::tools::DisplayKind::Shell { stdout, exit, .. } => {
                        (*exit, stdout.clone(), *exit == 0)
                    }
                    _ => (0, out.for_model.clone(), true),
                },
                Err(e) => (-1, format!("error: {e}"), false),
            };
            let completion = reg.finish(&jid, exit, stdout, ok).await;
            let mut payload = json!({
                "id": jid, "callId": cid, "exit": exit, "ok": ok,
                "origin": origin, "sessionId": sid,
            });
            if let Some(c) = &completion {
                payload["durationMs"] = json!(c.duration_ms);
                payload["logPath"] = json!(c.log_path);
                payload["notifyAgent"] = json!(true);
            }
            hub2.publish(&sid, "term.end", payload);
        });

        let mut inner = self.inner.lock().await;
        inner.jobs.insert(id.clone(), job.clone());
        inner.handles.insert(id.clone(), handle);
        inner.order.push(id);
        Self::prune(&mut inner);
        Ok(inner.jobs.get(&job.id).cloned().unwrap_or(job))
    }

    /// 取走某会话的后台任务完成通知（模型侧步骤边界调用，取走即清空）。
    pub async fn take_completions(&self, session_id: &str) -> Vec<Completion> {
        let mut inner = self.inner.lock().await;
        inner.completions.remove(session_id).unwrap_or_default()
    }

    /// 是否有会话在等后台通知（前端/测试用）。
    pub async fn pending_completions(&self, session_id: &str) -> usize {
        let inner = self.inner.lock().await;
        inner
            .completions
            .get(session_id)
            .map(|v| v.len())
            .unwrap_or(0)
    }

    /// 标记完成并把「通知正文」排进队列。返回的通知就是模型会读到的那段文本。
    async fn finish(&self, id: &str, exit: i32, output: String, ok: bool) -> Option<Completion> {
        let mut inner = self.inner.lock().await;
        inner.handles.remove(id);
        let job = inner.jobs.get_mut(id)?;
        // B-38：已被 kill 的任务保留 killed 状态与 kill 事件，不被事后退出覆盖。
        if job.status == "killed" {
            return None;
        }
        job.status = "exited".into();
        job.exit = Some(exit);
        job.ended_at = Some(now_ms());
        job.output = tail(&output);
        let ended = job.ended_at.unwrap_or_else(now_ms);
        let duration_ms = ended.saturating_sub(job.started_at);
        // 用户手敲的终端结束不需要回填给模型——那不是模型发起的动作。
        if job.session_id.is_empty() {
            return None;
        }
        let tail_out = tail(&output);
        let text = format_completion(
            &job.command,
            &job.id,
            exit,
            duration_ms,
            job.log_path.as_deref(),
            &tail_out,
        );
        let done = Completion {
            id: job.id.clone(),
            session_id: job.session_id.clone(),
            command: job.command.clone(),
            exit,
            ok,
            duration_ms,
            log_path: job.log_path.clone(),
            tail: tail_out,
            text,
        };
        inner
            .completions
            .entry(done.session_id.clone())
            .or_default()
            .push(done.clone());
        Some(done)
    }

    /// Abort a running job. The shell tool's child is `kill_on_drop`, so
    /// aborting the task tears the process down as well.
    pub async fn kill(&self, hub: &EventHub, id: &str) -> bool {
        let mut inner = self.inner.lock().await;
        let Some(handle) = inner.handles.remove(id) else {
            return false;
        };
        handle.abort();
        let call_id = inner
            .jobs
            .get(id)
            .map(|j| j.call_id.clone())
            .unwrap_or_else(|| id.to_string());
        let session_id = inner
            .jobs
            .get(id)
            .map(|j| j.session_id.clone())
            .unwrap_or_default();
        if let Some(job) = inner.jobs.get_mut(id) {
            job.status = "killed".into();
            job.ended_at = Some(now_ms());
        }
        drop(inner);
        hub.publish(
            &session_id,
            "term.end",
            json!({"id": id, "callId": call_id, "exit": null, "ok": false, "killed": true,
                   "sessionId": session_id}),
        );
        true
    }

    pub async fn list(&self) -> Vec<TermJob> {
        let inner = self.inner.lock().await;
        let mut out: Vec<TermJob> = inner
            .order
            .iter()
            .filter_map(|id| inner.jobs.get(id).cloned())
            .collect();
        out.sort_by_key(|j| j.started_at);
        out
    }

    /// Drop finished jobs, keep running ones.
    pub async fn clear(&self) {
        let mut inner = self.inner.lock().await;
        let running: Vec<String> = inner
            .jobs
            .values()
            .filter(|j| j.status == "running")
            .map(|j| j.id.clone())
            .collect();
        inner.jobs.retain(|id, _| running.contains(id));
        inner.order.retain(|id| running.iter().any(|r| r == id));
    }

    fn prune(inner: &mut Inner) {
        while inner.jobs.len() > MAX_JOBS {
            let victim = inner
                .order
                .iter()
                .find(|id| inner.jobs.get(id.as_str()).map(|j| j.status != "running").unwrap_or(false))
                .cloned();
            match victim {
                Some(id) => {
                    inner.jobs.remove(&id);
                    inner.handles.remove(&id);
                    inner.order.retain(|x| *x != id);
                }
                None => break,
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tail_keeps_the_end_on_char_boundaries() {
        let long: String = std::iter::repeat('答').take(MAX_TAIL + 10).collect();
        let t = tail(&long);
        assert_eq!(t.chars().count(), MAX_TAIL);
        assert!(t.ends_with('答'));
    }

    #[test]
    fn tail_strips_ansi_and_control_chars() {
        let raw = "正常输出\u{1B}[31m红色\u{1B}[0m\n下一行\r\0\u{07}";
        let t = tail(raw);
        assert!(!t.contains('\u{1B}'));
        assert!(!t.contains('\r'));
        assert!(!t.contains('\0'));
        assert!(!t.contains('\u{07}'));
        assert!(t.contains("正常输出"));
        assert!(t.contains("红色"));
        assert!(t.contains('\n'));
    }

    #[tokio::test]
    async fn list_is_empty_before_any_job() {
        let reg = TerminalRegistry::new();
        assert!(reg.list().await.is_empty());
        assert!(!reg.kill(&EventHub::new(), "term_nope").await);
    }

    #[test]
    fn completion_notice_names_the_id_exit_and_log() {
        let text = format_completion(
            "npm run build",
            "exec_abc",
            0,
            12_340,
            Some("C:\\Temp\\s\\call_1-stdout.log"),
            "第一行\n\n第二行\n",
        );
        assert!(text.starts_with("<task-notification>"));
        assert!(text.contains("exec_abc"));
        assert!(text.contains("exit code 0"));
        assert!(text.contains("12.3s"));
        assert!(text.contains("C:\\Temp\\s\\call_1-stdout.log"));
        // 空行被压掉，正文按行给模型
        assert!(text.contains("第一行\n第二行\n"));
        assert!(text.trim_end().ends_with("</task-notification>"));
    }

    #[test]
    fn completion_notice_reports_missing_output_and_long_runs() {
        let quiet = format_completion("cmd", "exec_q", 1, 65_000, None, "   \n\n");
        assert!(quiet.contains("exit code 1"));
        assert!(quiet.contains("1m5s"), "分钟级时长要可读: {quiet}");
        assert!(quiet.contains("(no output)"));

        let many: String = (0..100).map(|i| format!("line{i}\n")).collect();
        let long = format_completion("cmd", "exec_l", 0, 900, None, &many);
        assert!(long.contains("earlier lines omitted"));
        assert!(long.contains("line99"), "尾巴必须在");
        assert!(!long.contains("line0\n"), "太早的行该被省略");
    }

    #[test]
    fn agent_log_path_is_scoped_and_sanitised() {
        let p = agent_log_path("sess/../evil", "call_00_x");
        let shown = p.display().to_string();
        assert!(shown.contains("call_00_x-stdout.log"));
        // 会话 id 里的分隔符被抹平，路径不会跑出日志根
        assert!(!shown.contains("..\\") && !shown.contains("../"));
        assert!(shown.contains("parable-bash-"), "日志根要带随机后缀: {shown}");
    }

    #[tokio::test]
    async fn completions_are_queued_per_session_and_drained_once() {
        let reg = TerminalRegistry::new();
        assert_eq!(reg.pending_completions("s1").await, 0);
        // 直接构造一条完成记录（不真跑命令：这里验的是队列语义）
        {
            let mut inner = reg.inner.lock().await;
            inner.jobs.insert(
                "exec_1".into(),
                TermJob {
                    id: "exec_1".into(),
                    call_id: "call_1".into(),
                    session_id: "s1".into(),
                    command: "echo hi".into(),
                    cwd: ".".into(),
                    status: "running".into(),
                    exit: None,
                    started_at: now_ms().saturating_sub(5),
                    ended_at: None,
                    output: String::new(),
                    origin: "agent".into(),
                    log_path: Some("x.log".into()),
                },
            );
            inner.order.push("exec_1".into());
        }
        let done = reg.finish("exec_1", 0, "hi\n".into(), true).await;
        assert!(done.is_some(), "agent 的任务要生成通知");
        assert_eq!(reg.pending_completions("s1").await, 1);
        let taken = reg.take_completions("s1").await;
        assert_eq!(taken.len(), 1);
        assert_eq!(taken[0].id, "exec_1");
        // 取走即清空，不会重复通知
        assert!(reg.take_completions("s1").await.is_empty());
    }

    #[tokio::test]
    async fn user_terminals_do_not_notify_the_model() {
        let reg = TerminalRegistry::new();
        {
            let mut inner = reg.inner.lock().await;
            inner.jobs.insert(
                "term_1".into(),
                TermJob {
                    id: "term_1".into(),
                    call_id: "term_1".into(),
                    session_id: String::new(),
                    command: "dir".into(),
                    cwd: ".".into(),
                    status: "running".into(),
                    exit: None,
                    started_at: now_ms(),
                    ended_at: None,
                    output: String::new(),
                    origin: "user".into(),
                    log_path: None,
                },
            );
        }
        assert!(reg.finish("term_1", 0, "x".into(), true).await.is_none());
    }

    /// 端到端：真的起一个后台命令 → 日志落盘可读 → 结束事件发出 →
    /// 完成通知入队。这条串起了 bash(background:true) 的三个承诺。
    #[cfg(windows)]
    #[tokio::test]
    async fn background_agent_command_logs_finishes_and_notifies() {
        let reg = TerminalRegistry::new();
        let hub = EventHub::new();
        let mut rx = hub.subscribe();
        let job = reg
            .start_agent(
                hub.clone(),
                std::env::temp_dir(),
                "echo hello-from-background".into(),
                "sess-int",
                "call_00_test",
            )
            .await
            .unwrap();
        assert!(job.id.starts_with("exec_"));
        let log = job.log_path.clone().expect("agent 任务必须有日志路径");

        // 等它跑完（最多 20s），期间把事件和完成通知都收齐：finish 先入队
        // 再 publish，只看通知就收不到 term.end。
        let mut saw_end = false;
        let mut saw_start = false;
        let mut completion = None;
        for _ in 0..200 {
            while let Ok(ev) = rx.try_recv() {
                if ev.kind == "term.start" && ev.payload["id"] == job.id.as_str() {
                    saw_start = true;
                    assert_eq!(ev.payload["origin"], "agent");
                    assert!(ev.payload["logPath"].is_string(), "start 事件要带日志路径");
                }
                if ev.kind == "term.end" && ev.payload["id"] == job.id.as_str() {
                    saw_end = true;
                    assert_eq!(ev.payload["notifyAgent"], true);
                }
            }
            if completion.is_none() {
                completion = reg.take_completions("sess-int").await.pop();
            }
            if completion.is_some() && saw_start && saw_end {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(100)).await;
        }
        let c = completion.expect("后台命令结束后必须产出通知");
        assert_eq!(c.id, job.id);
        assert_eq!(c.exit, 0);
        assert!(saw_start, "term.start 事件要发给前端");
        assert!(saw_end, "term.end 事件要发给前端");
        assert!(std::path::Path::new(&log).exists(), "日志要落盘: {log}");
        let body = std::fs::read_to_string(&log).unwrap();
        assert!(body.contains("hello-from-background"), "日志内容: {body}");
        // 通知正文里要带 id、退出码和日志路径（模型据此决定是否 Read）
        assert!(c.text.contains(&job.id));
        assert!(c.text.contains("exit code 0"));
        assert!(c.text.contains(&log));
        // 用户自己的终端不产生日志、不打扰模型
        let user = reg
            .start(hub.clone(), std::env::temp_dir(), "echo hi".into())
            .await
            .unwrap();
        assert!(user.log_path.is_none());
        assert_eq!(user.origin, "user");
        reg.kill(&hub, &user.id).await;
    }
}
