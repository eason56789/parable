//! LLM providers. `neutral` is the conversation format the agent loop keeps;
//! each provider converts it to its own wire format and back.

pub mod anthropic;
pub mod openai;
pub mod opencode_free;

use crate::error::HarnessError;
use crate::token::Usage;
use async_trait::async_trait;
use futures::Stream;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::pin::Pin;

// ---------------------------------------------------------------- neutral types

#[derive(Debug, Clone, Serialize, Deserialize)]
pub enum UserPart {
    Text(String),
    /// Base64 image for vision (computer use screenshots).
    Image {
        media_type: String,
        data: String,
    },
    ToolResult {
        id: String,
        content: String,
        #[serde(default)]
        is_error: bool,
    },
    /// 用户附件的 UI 元数据（芯片行 + 点击打开文件所在位置）。模型侧不发：
    /// 附件内容已由 inline_attachments 注入 Text，这里只服务界面重放——
    /// 否则刷新后附件芯片消失、无处可点。
    File {
        name: String,
        path: String,
        #[serde(default)]
        size: u64,
    },
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub enum AsstPart {
    Text(String),
    Thinking {
        text: String,
        /// Provider signature, required when replaying thinking blocks.
        #[serde(default)]
        signature: String,
        /// 这段思考实际花了多少毫秒。界面重放时用它显示「思考了 N 秒」；
        /// 旧数据没有这个字段时按 0 处理，界面会隐藏时长而不是猜一个 1。
        #[serde(default)]
        ms: u64,
    },
    ToolUse {
        id: String,
        name: String,
        args: Value,
    },
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub enum Msg {
    User(Vec<UserPart>),
    Assistant(Vec<AsstPart>),
}

impl Msg {
    pub fn user(text: impl Into<String>) -> Self {
        Msg::User(vec![UserPart::Text(text.into())])
    }
    pub fn assistant(text: impl Into<String>) -> Self {
        Msg::Assistant(vec![AsstPart::Text(text.into())])
    }

    /// Rough token estimate for this message.
    pub fn estimate(&self) -> usize {
        match self {
            Msg::User(parts) => parts
                .iter()
                .map(|p| match p {
                    UserPart::Text(t) => crate::token::estimate(t),
                    // 视觉图按固定价估算（截图约一张 ~1100 tok 量级）。
                    UserPart::Image { .. } => 1100,
                    UserPart::ToolResult { content, .. } => crate::token::estimate(content) + 8,
                    // 附件芯片只服务界面，模型侧看到的是 Text 注记。
                    UserPart::File { .. } => 0,
                })
                .sum(),
            Msg::Assistant(parts) => parts
                .iter()
                .map(|p| match p {
                    AsstPart::Text(t) => crate::token::estimate(t),
                    AsstPart::Thinking { text, .. } => crate::token::estimate(text) + 8,
                    AsstPart::ToolUse { args, .. } => crate::token::estimate(&args.to_string()) + 8,
                })
                .sum(),
        }
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct ToolSpec {
    pub name: String,
    pub description: String,
    pub input_schema: Value,
}

#[derive(Debug, Clone)]
pub struct ChatRequest {
    pub model: String,
    pub system: String,
    pub messages: Vec<Msg>,
    /// Tool schemas. Shared behind an `Arc` so the per-step clone in the
    /// agent loop does not copy 19 JSON schemas every time.
    pub tools: std::sync::Arc<Vec<ToolSpec>>,
    /// 输出 token 上限。None = 用各 provider 现有默认值（anthropic/openai
    /// chat 回落 8192、responses 不发送——与改动前行为一致）。
    pub max_tokens: Option<u32>,
    /// 采样温度。None = 不覆盖（anthropic 保持 1.0、openai 不发送）；
    /// 配置了才写进请求体。思考模式下 anthropic 侧仍不发送（API 要求
    /// 思考开启时温度必须缺省或 1）。
    pub temperature: Option<f32>,
    /// 思考档位:0 = 显式关闭(不发送任何 thinking/reasoning 参数),1 = low,
    /// 2 = medium,3 = high。各 provider 自行映射到线上协议的具体字段。
    pub thinking_level: u32,
    /// 工作区目录（wire 无关的元数据；OpenCode 免费通道拿它拼 `<env>` 块，
    /// 其他 provider 忽略）。
    pub workspace: String,
}

/// One item coming back from a streaming completion.
#[derive(Debug, Clone)]
pub enum StreamChunk {
    Text(String),
    Reasoning(String),
    /// 思考流结束:携带 provider 的 thinking 签名,上层回填到
    /// `AsstPart::Thinking.signature`,Anthropic 回放时必需。
    ReasoningDone {
        signature: String,
    },
    ToolCallStart {
        id: String,
        name: String,
    },
    ToolCallArgsDelta {
        id: String,
        delta: String,
    },
    ToolCallDone {
        id: String,
        name: String,
        args: Value,
    },
    Done {
        usage: Usage,
        stop_reason: Option<String>,
    },
}

pub type ChunkStream = Pin<Box<dyn Stream<Item = Result<StreamChunk, HarnessError>> + Send>>;

#[async_trait]
pub trait Provider: Send + Sync {
    /// Human name, e.g. "anthropic".
    fn kind(&self) -> &'static str;
    async fn stream_chat(&self, req: ChatRequest) -> Result<ChunkStream, HarnessError>;
    /// Cheap liveness check against the configured endpoint.
    async fn test(&self) -> Result<TestReport, HarnessError>;
}

#[derive(Debug, Clone, Serialize)]
pub struct TestReport {
    pub ok: bool,
    pub latency_ms: u64,
    pub message: String,
    pub models: Vec<String>,
}

/// Build a provider instance from config.
pub fn build(cfg: &crate::config::ProviderConfig) -> Result<Box<dyn Provider>, HarnessError> {
    match cfg.api.as_str() {
        "anthropic" => Ok(Box::new(anthropic::AnthropicProvider::new(cfg))),
        "openai" => Ok(Box::new(openai::chat(cfg))),
        "responses" => Ok(Box::new(openai::responses(cfg))),
        "opencode-free" => Ok(Box::new(opencode_free::OpenCodeFree::new(cfg))),
        other => Err(HarnessError::Config(format!("unknown api format: {other}"))),
    }
}

/// Estimate tokens for the whole request, used for the context meter.
pub fn estimate_request(req: &ChatRequest) -> (usize, usize, usize) {
    let system = crate::token::estimate(&req.system);
    let tools: usize = req
        .tools
        .iter()
        .map(|t| crate::token::estimate(&t.description) + crate::token::estimate(&t.input_schema.to_string()) + 12)
        .sum();
    let msgs: usize = req.messages.iter().map(|m| m.estimate()).sum();
    (system, tools, msgs)
}

/// 上游错误体脱敏：把可能被中转 / 中继回显在响应里的凭据值替换成 `***`，
/// 再按 UTF-8 字符边界截断到 1500 字节，然后才进错误链（前端 toast / 模型上下文）。
///
/// 覆盖形态：
/// - 请求头：`Authorization: <value>`、`x-api-key: <value>`（大小写不敏感）；
/// - 内联令牌：`Bearer <token>`；
/// - 键值对：`api_key=` / `key=` / `password=` / `token=` / `secret=`
///   （`&` 分隔的查询串 / 表单形态）。
pub fn redact_secrets(s: &str) -> String {
    let mut out = String::with_capacity(s.len().min(1500));
    for line in s.lines() {
        if !out.is_empty() {
            out.push('\n');
        }
        out.push_str(&redact_line(line));
    }
    truncate_boundary(&out, 1500)
}

fn redact_line(line: &str) -> String {
    // 请求头形态：`Authorization: Bearer xxx` / `x-api-key: xxx`。
    if let Some((name, _value)) = line.split_once(':') {
        let name_lower = name.trim().to_ascii_lowercase();
        if matches!(name_lower.as_str(), "authorization" | "x-api-key") {
            return format!("{}: ***", name.trim());
        }
    }
    // 键值对形态：按 `&` 分段，命中敏感键则把值打码；段内再兜底打码 bearer 令牌。
    let mut parts: Vec<String> = Vec::new();
    for seg in line.split('&') {
        if let Some((k, _v)) = seg.split_once('=') {
            let k_lower = k.trim().to_ascii_lowercase();
            if matches!(
                k_lower.as_str(),
                "api_key" | "api-key" | "key" | "password" | "token" | "secret"
            ) {
                parts.push(format!("{k}=***"));
                continue;
            }
        }
        parts.push(redact_bearer(seg));
    }
    parts.join("&")
}

/// 段内大小写不敏感地找 `bearer`，把其后空白后的非空白令牌替换成 `***`。
fn redact_bearer(seg: &str) -> String {
    let lower = seg.to_ascii_lowercase();
    let Some(idx) = lower.find("bearer") else {
        return seg.to_string();
    };
    let after = &seg[idx + "bearer".len()..];
    let trimmed = after.trim_start();
    let ws_len = after.len() - trimmed.len();
    let token_end = trimmed.find(char::is_whitespace).unwrap_or(trimmed.len());
    let token = &trimmed[..token_end];
    if token.is_empty() {
        return seg.to_string();
    }
    let head = &seg[..idx + "bearer".len() + ws_len];
    let rest = &trimmed[token_end..];
    format!("{head}***{rest}")
}

/// 与各 provider 私有 `truncate` 同款的字符边界安全截断。
fn truncate_boundary(s: &str, n: usize) -> String {
    if s.len() <= n {
        return s.to_string();
    }
    let mut end = n;
    while end > 0 && !s.is_char_boundary(end) {
        end -= 1;
    }
    format!("{}…(truncated)", &s[..end])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn redacts_header_credentials() {
        let out = redact_secrets("Authorization: Bearer sk-secret-12345");
        assert!(!out.contains("sk-secret-12345"));
        assert!(out.contains("***"));

        let out = redact_secrets("X-Api-Key: sk-abcdef");
        assert!(!out.contains("sk-abcdef"));
        assert!(out.contains("***"));
    }

    #[test]
    fn redacts_key_value_pairs() {
        let msg = "api_key=sk-111&token=tok-222&password=hunter2&secret=shh&key=k3";
        let out = redact_secrets(msg);
        for secret in ["sk-111", "tok-222", "hunter2", "shh", "k3"] {
            assert!(!out.contains(secret), "leaked {secret} in {out}");
        }
        assert!(out.contains("api_key=***"));
        assert!(out.contains("token=***"));
        assert!(out.contains("password=***"));
        assert!(out.contains("secret=***"));
        assert!(out.contains("key=***"));
    }

    #[test]
    fn redacts_inline_bearer() {
        let out = redact_secrets("upstream said bearer eyJhbGciOi9fQ at this time");
        assert!(!out.contains("eyJhbGciOi9fQ"));
        assert!(out.contains("***"));
    }

    #[test]
    fn plain_text_without_secrets_is_unchanged() {
        let msg = "model=claude-4&name=test&note=hello world, nothing sensitive here";
        assert_eq!(redact_secrets(msg), msg);
    }

    #[test]
    fn truncates_to_1500_bytes_on_boundary() {
        let long = "x".repeat(2000);
        let out = redact_secrets(&long);
        assert!(out.len() <= 1500 + "…(truncated)".len());
        assert!(out.contains("(truncated)"));
    }
}
