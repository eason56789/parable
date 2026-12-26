//! Anthropic Messages API streaming (`/v1/messages`).
//!
//! Works against api.anthropic.com and against Anthropic-compatible relays
//! (DeepSeek `/anthropic`, Kimi, GLM, and public proxies), which share the wire
//! format but vary in how much of `thinking` / `cache_control` they accept.

use super::*;
use crate::config::ProviderConfig;
use crate::token::Usage;
use async_trait::async_trait;
use bytes::Bytes;
use futures::{Stream, StreamExt};
use serde_json::{json, Value};
use std::collections::HashMap;

pub struct AnthropicProvider {
    base_url: String,
    api_key: String,
    model: String,
    pub thinking_supported: bool,
    /// 仅官方 api.anthropic.com 注入 prompt cache 断点：兼容中转对
    /// `cache_control` 的支持参差不齐，不能默认往第三方网关发未知字段。
    cache_breakpoints: bool,
}

/// 只有官方 Anthropic 端点保证支持 `cache_control`，中转站可能直接 400。
fn is_official_anthropic_base(base_url: &str) -> bool {
    let host = reqwest::Url::parse(base_url.trim())
        .ok()
        .and_then(|u| u.host_str().map(|h| h.to_ascii_lowercase()));
    matches!(host.as_deref(), Some("api.anthropic.com"))
}

impl AnthropicProvider {
    pub fn new(cfg: &ProviderConfig) -> Self {
        Self {
            base_url: cfg.base_url.trim_end_matches('/').to_string(),
            api_key: cfg.key.clone(),
            model: String::new(),
            thinking_supported: false,
            cache_breakpoints: is_official_anthropic_base(&cfg.base_url),
        }
    }

    /// Bind a concrete model id for the next call.
    pub fn with_model(mut self, model: &str, thinking_supported: bool) -> Self {
        self.model = model.to_string();
        self.thinking_supported = thinking_supported;
        self
    }

    fn url(&self) -> String {
        if self.base_url.ends_with("/v1/messages") {
            self.base_url.clone()
        } else if self.base_url.ends_with("/v1") {
            format!("{}/messages", self.base_url)
        } else {
            format!("{}/v1/messages", self.base_url)
        }
    }

    fn headers(&self) -> reqwest::header::HeaderMap {
        let mut h = reqwest::header::HeaderMap::new();
        h.insert(
            "x-api-key",
            self.api_key
                .parse()
                .unwrap_or_else(|_| reqwest::header::HeaderValue::from_static("")),
        );
        h.insert("anthropic-version", reqwest::header::HeaderValue::from_static("2023-06-01"));
        h.insert("content-type", reqwest::header::HeaderValue::from_static("application/json"));
        h
    }
}

pub fn build_messages(messages: &[Msg]) -> Value {
    let mut out = Vec::new();
    for m in messages {
        match m {
            Msg::User(parts) => {
                let content: Vec<Value> = parts
                    .iter()
                    // 附件芯片元数据只服务界面；模型侧内容已注入 Text。
                    .filter(|p| !matches!(p, UserPart::File { .. }))
                    .map(|p| match p {
                        UserPart::Text(t) => json!({"type":"text","text": t}),
                        UserPart::Image { media_type, data } => json!({
                            "type":"image",
                            "source":{"type":"base64","media_type": media_type,"data": data}
                        }),
                        UserPart::ToolResult { id, content, is_error } => {
                            let mut v = json!({"type":"tool_result","tool_use_id": id,"content": content});
                            if *is_error {
                                v["is_error"] = json!(true);
                            }
                            v
                        }
                        UserPart::File { .. } => unreachable!("filtered above"),
                    })
                    .collect();
                out.push(json!({"role":"user","content": content}));
            }
            Msg::Assistant(parts) => {
                let mut content = Vec::new();
                for p in parts {
                    match p {
                        AsstPart::Text(t) => {
                            if !t.is_empty() {
                                content.push(json!({"type":"text","text": t}));
                            }
                        }
                        AsstPart::Thinking { text, signature, .. } => {
                            // Thinking blocks must be replayed with their signature.
                            // If the relay never issued one we drop the block instead
                            // of sending an invalid payload.
                            if !signature.is_empty() {
                                content.push(json!({
                                    "type":"thinking","thinking": text,"signature": signature
                                }));
                            }
                        }
                        AsstPart::ToolUse { id, name, args } => {
                            content.push(json!({"type":"tool_use","id": id,"name": name,"input": args}));
                        }
                    }
                }
                if content.is_empty() {
                    // 折叠后一条内容都不剩（比如 thinking 块因缺 signature 被
                    // 丢弃、空 Text 被过滤）：整条跳过而不是发空 text 块——
                    // 真实 API 会把 `{"type":"text","text":""}` 判 400。
                    // 对重放语义这是最安全的落点：空 assistant 轮不携带任何
                    // 信息，跳过它只少一个空轮；Anthropic 对连续同角色消息
                    // 会自动合并，不会破坏后续 tool_result 的 user 轮。
                    continue;
                }
                out.push(json!({"role":"assistant","content": content}));
            }
        }
    }
    Value::Array(out)
}

/// 默认输出 token 预算。
///
/// 固定 8192 在一次 `write_file` 写整页 HTML 这类长工具参数时会截断
/// （`stop_reason=max_tokens`，参数 JSON 只剩半截 → `__args_error`）。
/// 与 openai.rs 的 DeepSeek 预算保持一致：DeepSeek 模型开启思考时给
/// 32768（最高档 65536）；其他支持思考的模型也给 32768 留足正文空间；
/// 普通模型维持 8192，避免向只支持小输出的模型发送过大的 max_tokens。
/// 若兼容中转仍以 400 拒绝 max_tokens，stream_chat 会自动下调重试。
fn default_max_tokens(model: &str, thinking_supported: bool, thinking_level: u32) -> u32 {
    let deepseek = model.to_ascii_lowercase().contains("deepseek");
    if deepseek && thinking_level > 0 {
        if thinking_level >= 3 {
            65536
        } else {
            32768
        }
    } else if thinking_level > 0 && thinking_supported {
        32768
    } else {
        8192
    }
}

pub fn build_body(req: &ChatRequest, thinking_supported: bool) -> Value {
    build_body_with_cache(req, thinking_supported, false)
}

/// `cache_breakpoints=true` 时在最后一个工具和 system 末块上挂
/// `cache_control: {type:"ephemeral"}`：工具 + 系统提示词是整轮里最稳定的
/// 前缀，打上断点后后续轮次可直接读缓存，而不是每次重新计费。
pub fn build_body_with_cache(
    req: &ChatRequest,
    thinking_supported: bool,
    cache_breakpoints: bool,
) -> Value {
    let mut tools: Vec<Value> = req
        .tools
        .iter()
        .map(|t| {
            json!({
                "name": t.name,
                "description": t.description,
                "input_schema": t.input_schema,
            })
        })
        .collect();
    if cache_breakpoints {
        if let Some(last) = tools.last_mut() {
            last["cache_control"] = json!({"type": "ephemeral"});
        }
    }

    // max_tokens：显式配置优先；None 用按模型/思考档位计算的默认预算
    //（历史固定 8192 会截断长工具参数）；1024 是 API 的硬下限。
    let mut max_tokens = req
        .max_tokens
        .unwrap_or_else(|| default_max_tokens(&req.model, thinking_supported, req.thinking_level))
        .max(1024);
    let mut body = json!({
        "model": req.model,
        "max_tokens": max_tokens,
        "messages": build_messages(&req.messages),
        "stream": true,
    });
    if !req.system.is_empty() {
        body["system"] = if cache_breakpoints {
            json!([{
                "type": "text",
                "text": req.system,
                "cache_control": {"type": "ephemeral"},
            }])
        } else {
            json!(req.system)
        };
    }
    if !tools.is_empty() {
        body["tools"] = json!(tools);
    }
    if req.thinking_level > 0 && thinking_supported {
        let budget = match req.thinking_level {
            1 => 1024u32,
            2 => 4096,
            _ => 8192,
        };
        if max_tokens <= budget {
            max_tokens = budget * 2;
            body["max_tokens"] = json!(max_tokens);
        }
        body["thinking"] = json!({"type":"enabled","budget_tokens": budget});
        // With thinking enabled the API requires temperature to be unset or 1:
        // 即使配置了 temperature 也保持不发送（None 与 Some(x) 行为一致）。
    } else {
        // 温度：未配置保持既有默认 1.0；配置了才覆盖。
        body["temperature"] = json!(req.temperature.unwrap_or(1.0));
    }
    body
}

/// One parsed SSE frame.
struct Frame {
    event: String,
    data: String,
}

fn parse_frames(buf: &str) -> Vec<Frame> {
    let mut out = Vec::new();
    let mut event = String::new();
    let mut data = String::new();
    for line in buf.lines() {
        if line.starts_with(':') {
            continue; // comment / keepalive
        }
        if let Some(rest) = line.strip_prefix("event:") {
            event = rest.trim_start().to_string();
        } else if let Some(rest) = line.strip_prefix("data:") {
            if !data.is_empty() {
                data.push('\n');
            }
            data.push_str(rest.trim_start());
        }
    }
    if !data.is_empty() {
        out.push(Frame {
            event,
            data,
        });
    }
    out
}

struct BlockAcc {
    id: String,
    name: String,
    args: String,
    kind: String,
}

#[async_trait]
impl Provider for AnthropicProvider {
    fn kind(&self) -> &'static str {
        "anthropic"
    }

    async fn stream_chat(&self, mut req: ChatRequest) -> Result<ChunkStream, HarnessError> {
        if self.api_key.is_empty() {
            return Err(HarnessError::Provider(
                "no API key configured for this provider".into(),
            ));
        }
        if req.model.is_empty() {
            req.model = self.model.clone();
        }
        if req.model.is_empty() {
            return Err(HarnessError::Provider("no model id set for this request".into()));
        }
        let mut body = build_body_with_cache(&req, self.thinking_supported, self.cache_breakpoints);
        // 代理感知共享 client（设置 → 网络与隐私 → HTTP 代理）。
        // 回环地址走 300ms 快速失败 client：本地服务没起时秒级进「正在重连」，
        // 不等满 10s（见 config::is_loopback_base_url）。
        let client = crate::config::http_client_for(&self.url());
        // 429/5xx 退避重试:此时尚未产生任何流输出、请求体固定,重发是安全的;
        // 拿到成功响应(或不可重试的失败)后循环结束,流式阶段不再重试。
        // 传输错误(连接拒绝/DNS)不在此层重试——agent 层按 1s 间隔统一重连。
        let mut attempt = 0u32;
        let resp = loop {
            let sent = client
                .post(self.url())
                .headers(self.headers())
                .json(&body)
                .send()
                .await;
            match sent {
                Ok(r) => {
                    let status = r.status();
                    // 成功响应原样交给流式解析;错误体在这里读完,判重试。
                    if status.is_success() {
                        break r;
                    }
                    let retry_after = retry_after_ms(&r);
                    let text = r.text().await.unwrap_or_default();
                    // 上游（多为兼容中转）若不接受我们给长输出准备的
                    // max_tokens，会以 400 点名 max_tokens 上限；按一半逐步
                    // 下调重试，最低回到历史默认 8192，避免整轮直接失败。
                    if status.as_u16() == 400 && mentions_max_tokens(&text) {
                        let current = body["max_tokens"].as_u64().unwrap_or(0);
                        if current > 8192 {
                            let next = (current / 2).max(8192);
                            tracing::warn!(
                                "anthropic: 上游拒绝 max_tokens={current}，自动下调为 {next} 重试"
                            );
                            body["max_tokens"] = json!(next);
                            continue;
                        }
                    }
                    // Anthropic 过载时错误体 type 是 overloaded_error,即使
                    // 状态码不在常规列表里也值得退避重试。
                    let overloaded = serde_json::from_str::<Value>(&text)
                        .ok()
                        .and_then(|v| {
                            v.pointer("/error/type")
                                .and_then(|t| t.as_str())
                                .map(String::from)
                        })
                        .is_some_and(|t| t == "overloaded_error");
                    if (retryable_status(status) || overloaded) && attempt < MAX_RETRIES {
                        attempt += 1;
                        let delay = retry_after.unwrap_or_else(|| backoff_delay(attempt - 1));
                        tracing::warn!(
                            "anthropic: HTTP {status}(第 {attempt}/{MAX_RETRIES} 次重试,{}ms 后)",
                            delay.as_millis()
                        );
                        tokio::time::sleep(delay).await;
                        continue;
                    }
                    return Err(HarnessError::Provider(format!(
                        "HTTP {status}: {}",
                        redact_secrets(&text)
                    )));
                }
                // 传输错误（连接拒绝/失败/DNS）不在这一层重试：agent 层的
                // 「正在重连 x/10」按 1s 间隔统一接管，两层叠加会让重连间隔
                // 变成 退避+1s 的好几秒。429/5xx 的带 Retry-After 退避保留。
                Err(e) => return Err(HarnessError::Http(e)),
            }
        };

        let byte_stream = resp.bytes_stream();
        let (tx, rx) = tokio::sync::mpsc::channel::<Result<StreamChunk, HarnessError>>(64);
        tokio::spawn(async move {
            let s = stream_chunks(byte_stream);
            futures::pin_mut!(s);
            while let Some(item) = s.next().await {
                if tx.send(item).await.is_err() {
                    break;
                }
            }
        });
        Ok(Box::pin(tokio_stream::wrappers::ReceiverStream::new(rx)))
    }

    async fn test(&self) -> Result<TestReport, HarnessError> {
        let t0 = std::time::Instant::now();
        if self.api_key.is_empty() {
            return Ok(TestReport {
                ok: false,
                latency_ms: 0,
                message: "API Key is empty".into(),
                models: vec![],
            });
        }
        // 代理感知共享 client；回环地址走 300ms 快速失败（同 stream 路径）。
        let client = crate::config::http_client_for(&self.url());
        let body = json!({
            "model": self.model,
            "max_tokens": 1,
            "messages": [{"role":"user","content":"ping"}],
        });
        let resp = client
            .post(self.url())
            .headers(self.headers())
            .json(&body)
            .send()
            .await;
        let latency = t0.elapsed().as_millis() as u64;
        match resp {
            Ok(r) => {
                let status = r.status();
                let text = r.text().await.unwrap_or_default();
                if status.is_success() {
                    let models = serde_json::from_str::<Value>(&text)
                        .ok()
                        .and_then(|v| v.get("model").and_then(|m| m.as_str()).map(|s| s.to_string()))
                        .into_iter()
                        .collect();
                    Ok(TestReport {
                        ok: true,
                        latency_ms: latency,
                        message: format!("OK (model: {})", self.model),
                        models,
                    })
                } else {
                    Ok(TestReport {
                        ok: false,
                        latency_ms: latency,
                        message: format!("HTTP {status}: {}", truncate(&text, 400)),
                        models: vec![],
                    })
                }
            }
            Err(e) => Ok(TestReport {
                ok: false,
                latency_ms: latency,
                message: format!("connection failed: {e}"),
                models: vec![],
            }),
        }
    }
}

fn truncate(s: &str, n: usize) -> String {
    if s.len() <= n {
        s.to_string()
    } else {
        let mut end = n;
        while end > 0 && !s.is_char_boundary(end) {
            end -= 1;
        }
        format!("{}…(truncated)", &s[..end])
    }
}

// ---------------------------------------------------------------- 退避重试

/// 首字节前失败的最大重试次数(429/5xx/网络错误)。
const MAX_RETRIES: u32 = 3;

/// 可重试状态码:429(限流)与 500/502/503/529(上游过载/网关故障);
/// 其余 4xx 是请求本身的问题,重发也是同样结果,不重试。
fn retryable_status(status: reqwest::StatusCode) -> bool {
    matches!(status.as_u16(), 429 | 500 | 502 | 503 | 529)
}

/// 退避时长:800ms * 2^n 封顶 8s,再加 0~250ms 抖动(同 opencode_free 的
/// 写法,用毫秒时钟低位当抖动源)。
fn backoff_delay(retry: u32) -> std::time::Duration {
    let base = (800u64 << retry.min(4)).min(8_000);
    let jitter = crate::event::now_ms() % 250;
    std::time::Duration::from_millis(base + jitter)
}

/// 错误体是否在说 max_tokens 超限（不同中转措辞略有差异）。
fn mentions_max_tokens(body: &str) -> bool {
    let lower = body.to_ascii_lowercase();
    lower.contains("max_tokens")
        || lower.contains("max_output_tokens")
        || lower.contains("maximum tokens")
        || (lower.contains("max") && lower.contains("token") && lower.contains("exceed"))
}

/// 解析 Retry-After 头(只认秒数形态;HTTP 日期形态回落到常规退避)。
fn retry_after_ms(resp: &reqwest::Response) -> Option<std::time::Duration> {
    let v = resp
        .headers()
        .get(reqwest::header::RETRY_AFTER)?
        .to_str()
        .ok()?
        .trim()
        .parse::<u64>()
        .ok()?;
    Some(std::time::Duration::from_millis(v.saturating_mul(1000)))
}

/// 合并 Anthropic SSE 的 usage 字段。官方 message_start 给输入/缓存量、
/// message_delta 给最终输出量；但部分兼容中转只在 message_delta 里补发全部
/// usage。逐字段取最大值：缺字段或占位 0 不会覆盖已收到的有效值。
fn merge_usage(usage: &mut Usage, u: &Value) {
    let field = |k: &str| u.get(k).and_then(|x| x.as_u64()).unwrap_or(0);
    usage.input_tokens = usage.input_tokens.max(field("input_tokens"));
    usage.output_tokens = usage.output_tokens.max(field("output_tokens"));
    usage.cache_read_input_tokens = usage
        .cache_read_input_tokens
        .max(field("cache_read_input_tokens"));
    let mut cache_creation = field("cache_creation_input_tokens");
    if let Some(nested) = u.get("cache_creation").and_then(|x| x.as_object()) {
        let sum: u64 = nested
            .values()
            .filter_map(|x| x.as_u64())
            .fold(0u64, |a, b| a.saturating_add(b));
        cache_creation = cache_creation.max(sum);
    }
    usage.cache_creation_input_tokens = usage.cache_creation_input_tokens.max(cache_creation);
}

fn stream_chunks<S>(byte_stream: S) -> impl Stream<Item = Result<StreamChunk, HarnessError>> + Send
where
    S: Stream<Item = Result<Bytes, reqwest::Error>> + Send + 'static,
{
    async_stream::stream! {
        futures::pin_mut!(byte_stream);
        // 字节缓冲:SSE 帧边界只在字节层找,完整帧才整体解码——避免跨 chunk
        // 被切断的多字节 UTF-8 字符被 from_utf8_lossy 打碎或误判成帧尾。
        let mut buf: Vec<u8> = Vec::with_capacity(8 * 1024);
        let mut usage = Usage::default();
        let mut blocks: HashMap<i64, BlockAcc> = HashMap::new();
        let mut stop_reason: Option<String> = None;

        'outer: while let Some(item) = byte_stream.next().await {
            let chunk = match item {
                Ok(c) => c,
                Err(e) => {
                    yield Err(HarnessError::Http(e));
                    return; // 出错后直接结束,不再补发 Done 掩盖错误
                }
            };
            buf.extend_from_slice(&chunk);

            // A frame is separated by a blank line.
            while let Some(end) = find_frame_boundary(&buf) {
                let raw = String::from_utf8_lossy(&buf[..end]).into_owned();
                buf.drain(..end);
                for frame in parse_frames(&raw) {
                    let data = frame.data.trim();
                    if data.is_empty() {
                        continue;
                    }
                    let v: Value = match serde_json::from_str(data) {
                        Ok(v) => v,
                        Err(_) => continue,
                    };
                    let ev = frame.event.as_str();
                    match ev {
                        "message_start" => {
                            if let Some(u) = v.pointer("/message/usage") {
                                merge_usage(&mut usage, u);
                            }
                        }
                        "content_block_start" => {
                            let index = v["index"].as_i64().unwrap_or(0);
                            let cb = &v["content_block"];
                            match cb["type"].as_str() {
                                Some("tool_use") => {
                                    let id = cb["id"].as_str().unwrap_or_default().to_string();
                                    let name = cb["name"].as_str().unwrap_or_default().to_string();
                                    blocks.insert(index, BlockAcc {
                                        id: id.clone(),
                                        name: name.clone(),
                                        args: String::new(),
                                        kind: "tool".into(),
                                    });
                                    yield Ok(StreamChunk::ToolCallStart { id, name });
                                }
                                Some("thinking") => {
                                    // thinking 块也要登记:后续 signature_delta
                                    // 才有落点,stop 时才知道要发 ReasoningDone。
                                    blocks.insert(index, BlockAcc {
                                        id: String::new(),
                                        name: String::new(),
                                        args: String::new(),
                                        kind: "thinking".into(),
                                    });
                                }
                                _ => {}
                            }
                        }
                        "content_block_delta" => {
                            let index = v["index"].as_i64().unwrap_or(0);
                            let d = &v["delta"];
                            match d["type"].as_str() {
                                Some("text_delta") => {
                                    if let Some(t) = d["text"].as_str() {
                                        if !t.is_empty() {
                                            yield Ok(StreamChunk::Text(t.to_string()));
                                        }
                                    }
                                }
                                Some("thinking_delta") => {
                                    if let Some(t) = d["thinking"].as_str() {
                                        if !t.is_empty() {
                                            yield Ok(StreamChunk::Reasoning(t.to_string()));
                                        }
                                    }
                                }
                                Some("signature_delta") => {
                                    if let Some(sig) = d["signature"].as_str() {
                                        if let Some(b) = blocks.get_mut(&index) {
                                            // 签名写进该 thinking 块(args 字段对
                                            // thinking 块复用作签名暂存)
                                            b.args.push_str(sig);
                                            b.kind = "thinking".into();
                                        }
                                    }
                                }
                                Some("input_json_delta") => {
                                    if let Some(p) = d["partial_json"].as_str() {
                                        let mut emit: Option<(String, String)> = None;
                                        if let Some(b) = blocks.get_mut(&index) {
                                            b.args.push_str(p);
                                            if b.kind == "tool" && !p.is_empty() {
                                                emit = Some((b.id.clone(), p.to_string()));
                                            }
                                        }
                                        if let Some((id, delta)) = emit {
                                            yield Ok(StreamChunk::ToolCallArgsDelta { id, delta });
                                        }
                                    }
                                }
                                _ => {}
                            }
                        }
                        "content_block_stop" => {
                            let index = v["index"].as_i64().unwrap_or(0);
                            if let Some(b) = blocks.remove(&index) {
                                if b.kind == "tool" {
                                    // 空参数串是合法的「无参调用」,直接给空对象;
                                    // 只有非空且解析失败才注入 __args_error,
                                    // 带回原因与原始串,让模型看到真实问题。
                                    let args: Value = if b.args.trim().is_empty() {
                                        json!({})
                                    } else {
                                        serde_json::from_str(&b.args).unwrap_or_else(|_| {
                                            json!({
                                                "__args_error": "arguments were not valid JSON",
                                                "raw": truncate(&b.args, 200),
                                            })
                                        })
                                    };
                                    yield Ok(StreamChunk::ToolCallDone {
                                        id: b.id,
                                        name: b.name,
                                        args,
                                    });
                                } else {
                                    // thinking 块结束:把采集到的签名交给上层
                                    // 回填 AsstPart::Thinking.signature
                                    if !b.args.is_empty() {
                                        yield Ok(StreamChunk::ReasoningDone {
                                            signature: b.args.clone(),
                                        });
                                    }
                                }
                            }
                        }
                        "message_delta" => {
                            // Anthropic 官方把最终 output_tokens 放在 message_delta；
                            // 部分兼容中转（如本地 Anthropic 网关）还会在
                            // message_delta.usage 里补发 input_tokens / cache 用量。
                            // 逐字段合并，避免把 message_start 里已有的非零值覆盖成 0。
                            if let Some(u) = v.get("usage") {
                                merge_usage(&mut usage, u);
                            }
                            // stop_reason 透传给上层(end_turn / max_tokens / tool_use …)
                            if let Some(sr) = v.pointer("/delta/stop_reason").and_then(|x| x.as_str()) {
                                stop_reason = Some(sr.to_string());
                            }
                        }
                        "message_stop" => {
                            break 'outer;
                        }
                        "error" => {
                            let msg = v
                                .pointer("/error/message")
                                .and_then(|x| x.as_str())
                                .unwrap_or("stream error")
                                .to_string();
                            yield Err(HarnessError::Provider(msg));
                            // 出错后直接结束,不再补发 Done 掩盖错误
                            return;
                        }
                        _ => {}
                    }
                }
            }
        }

        // 正常收尾(只发一次 Done):透传 message_delta 的 stop_reason,
        // 缺省按 end_turn 处理。
        yield Ok(StreamChunk::Done {
            usage,
            stop_reason: Some(stop_reason.unwrap_or_else(|| "end_turn".into())),
        });
    }
}

/// 在字节缓冲里定位下一个 SSE 帧的结束位置。SSE 以空行分帧:标准 `\n\n` /
/// `\r\n\r\n`,个别中转只有 `\r\r`。返回帧总字节数(含分隔符);None 表示
/// 还没有完整帧。只在字节层扫描,跨 chunk 被切断的 UTF-8 字符不会丢帧。
/// (与 openai.rs 的实现保持一致。)
fn find_frame_boundary(b: &[u8]) -> Option<usize> {
    let n = b.len();
    for i in 0..n {
        match b[i] {
            b'\n' => {
                if i + 1 < n && b[i + 1] == b'\n' {
                    return Some(i + 2);
                }
                if i + 1 < n && b[i + 1] == b'\r' && i + 2 < n && b[i + 2] == b'\n' {
                    return Some(i + 3);
                }
            }
            b'\r' => {
                if i + 1 < n && b[i + 1] == b'\r' {
                    return Some(i + 2);
                }
                if i + 1 < n && b[i + 1] == b'\n' {
                    if i + 2 < n && b[i + 2] == b'\n' {
                        return Some(i + 3);
                    }
                    if i + 3 < n && b[i + 2] == b'\r' && b[i + 3] == b'\n' {
                        return Some(i + 4);
                    }
                }
            }
            _ => {}
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_frames() {
        let raw = "event: content_block_delta\ndata: {\"x\":1}\n\n";
        let frames = parse_frames(raw);
        assert_eq!(frames.len(), 1);
        assert_eq!(frames[0].event, "content_block_delta");
    }

    #[test]
    fn frame_boundary_crlf() {
        let s = "event: a\ndata: b\r\n\r\nrest";
        let end = find_frame_boundary(s.as_bytes()).unwrap();
        assert_eq!(&s[..end], "event: a\ndata: b\r\n\r\n");
    }

    #[test]
    fn frame_boundary_survives_split_utf8() {
        // “ 的 UTF-8 是 E4 B8 80,切在中间时不能误判出帧边界
        let s = "data: {\"a\":\"中";
        let bytes = s.as_bytes();
        let cut = bytes.len() - 1; // 最后一个字节是多字节字符的尾巴
        let mut buf = Vec::new();
        buf.extend_from_slice(&bytes[..cut]);
        assert!(find_frame_boundary(&buf).is_none());
        buf.extend_from_slice(&bytes[cut..]);
        assert_eq!(find_frame_boundary(&buf), None, "没有空行就没有帧");
        let framed = format!("{s}\n\n");
        let mut buf2 = framed.as_bytes().to_vec();
        // 补上不完整字节也不影响已缓冲的完整帧定位
        buf2.push(0xE4);
        let end = find_frame_boundary(&buf2).unwrap();
        assert_eq!(framed.as_bytes(), &buf2[..end]);
    }

    #[test]
    fn cache_breakpoints_only_on_official_anthropic_endpoint() {
        assert!(is_official_anthropic_base("https://api.anthropic.com"));
        assert!(is_official_anthropic_base("https://api.anthropic.com/v1"));
        assert!(!is_official_anthropic_base("https://my-proxy.example.com/anthropic"));
        assert!(!is_official_anthropic_base("https://api.anthropic.com.evil.example"));
        let official: ProviderConfig = serde_json::from_value(json!({
            "id": "a", "name": "A", "base_url": "https://api.anthropic.com", "api": "anthropic"
        }))
        .unwrap();
        let relay: ProviderConfig = serde_json::from_value(json!({
            "id": "r", "name": "R", "base_url": "https://my-proxy.example.com/anthropic", "api": "anthropic"
        }))
        .unwrap();
        assert!(AnthropicProvider::new(&official).cache_breakpoints);
        assert!(!AnthropicProvider::new(&relay).cache_breakpoints);
    }

    #[test]
    fn cached_body_puts_ephemeral_breakpoints_on_system_and_last_tool() {
        let req = ChatRequest {
            model: "m".into(),
            system: "sys".into(),
            messages: vec![Msg::user("hi")],
            tools: std::sync::Arc::new(vec![
                ToolSpec {
                    name: "read_file".into(),
                    description: "read".into(),
                    input_schema: json!({"type":"object"}),
                },
                ToolSpec {
                    name: "bash".into(),
                    description: "run".into(),
                    input_schema: json!({"type":"object"}),
                },
            ]),
            max_tokens: Some(4096),
            temperature: None,
            thinking_level: 0,
            workspace: String::new(),
        };
        let body = build_body_with_cache(&req, true, true);
        assert_eq!(body["system"][0]["type"], "text");
        assert_eq!(body["system"][0]["text"], "sys");
        assert_eq!(body["system"][0]["cache_control"]["type"], "ephemeral");
        assert_eq!(body["tools"][1]["cache_control"]["type"], "ephemeral");
        assert!(body["tools"][0].get("cache_control").is_none());

        // 默认/中转路径仍发送纯字符串 system 和原生工具结构。
        let plain = build_body(&req, true);
        assert_eq!(plain["system"], json!("sys"));
        assert!(plain["tools"][0].get("cache_control").is_none());
        assert!(plain["tools"][1].get("cache_control").is_none());
    }

    #[test]
    fn body_includes_tools_and_thinking() {
        let req = ChatRequest {
            model: "m".into(),
            system: "sys".into(),
            messages: vec![Msg::user("hi")],
            tools: std::sync::Arc::new(vec![ToolSpec {
                name: "read_file".into(),
                description: "read".into(),
                input_schema: json!({"type":"object"}),
            }]),
            max_tokens: Some(4096),
            temperature: None,
            thinking_level: 2,
            workspace: String::new(),
        };
        let body = build_body(&req, true);
        assert_eq!(body["thinking"]["type"], "enabled");
        assert!(body["max_tokens"].as_i64().unwrap() > 4096);
    }

    /// max_tokens / temperature 透传：None 走既有默认（8192 / 1.0），有值
    /// 时原样进请求体。
    #[test]
    fn body_applies_configured_sampling_params() {
        let mk = |max_tokens: Option<u32>, temperature: Option<f32>, thinking: u32| ChatRequest {
            model: "m".into(),
            system: String::new(),
            messages: vec![Msg::user("hi")],
            tools: std::sync::Arc::new(Vec::new()),
            max_tokens,
            temperature,
            thinking_level: thinking,
            workspace: String::new(),
        };
        // 默认值：行为与改动前完全一致。
        let body = build_body(&mk(None, None, 0), true);
        assert_eq!(body["max_tokens"], json!(8192));
        assert_eq!(body["temperature"], json!(1.0));
        // 有值：透传（f32 经 serde_json 以 f64 表示，期望值同样按 f32 构造）。
        let body = build_body(&mk(Some(2048), Some(0.3), 0), true);
        assert_eq!(body["max_tokens"], json!(2048));
        assert_eq!(body["temperature"], json!(0.3_f32));
        // 思考模式：温度不发送（API 要求思考开启时温度缺省或 1），max_tokens 仍生效。
        let body = build_body(&mk(Some(16384), Some(0.3), 1), true);
        assert_eq!(body["max_tokens"], json!(16384));
        assert!(body.get("temperature").is_none());
    }

    /// 默认预算：DeepSeek 模型（哪怕走自定义 Anthropic 中转）按思考档位
    /// 给 32768/65536，避免一次长 write_file 在 8192 处被截断成坏 JSON；
    /// 显式配置仍优先，普通模型维持 8192。
    #[test]
    fn default_max_tokens_avoids_truncating_long_tool_args() {
        assert_eq!(default_max_tokens("deepseek-v4.1-flash", false, 2), 32768);
        assert_eq!(default_max_tokens("deepseek-v4.1-flash", false, 3), 65536);
        assert_eq!(default_max_tokens("deepseek-chat", false, 0), 8192);
        assert_eq!(default_max_tokens("claude-sonnet-4-5", true, 2), 32768);
        assert_eq!(default_max_tokens("claude-3-5-sonnet", false, 0), 8192);

        let mut req = ChatRequest {
            model: "deepseek-v4.1-flash".into(),
            system: String::new(),
            messages: vec![Msg::user("hi")],
            tools: std::sync::Arc::new(Vec::new()),
            max_tokens: Some(4096),
            temperature: None,
            thinking_level: 2,
            workspace: String::new(),
        };
        assert_eq!(build_body(&req, false)["max_tokens"], json!(4096));
        req.max_tokens = None;
        let body = build_body(&req, false);
        assert_eq!(body["max_tokens"], json!(32768));
        assert!(body.get("thinking").is_none());
    }

    #[test]
    fn detects_upstream_max_tokens_rejections() {
        assert!(mentions_max_tokens(
            "{\"error\":{\"message\":\"max_tokens: 32768 > 16384, which is the maximum allowed\"}}"
        ));
        assert!(mentions_max_tokens("maximum tokens exceeded"));
        assert!(!mentions_max_tokens("invalid api key"));
    }

    /// 部分 Anthropic 兼容中转把 input_tokens / cache 用量放在 message_delta
    /// 而不是 message_start；两边都要合并，且不能被 0 覆盖。
    #[tokio::test]
    async fn stream_merges_usage_from_message_start_and_delta() {
        let payload = concat!(
            "event: message_start\n",
            "data: {\"type\":\"message_start\",\"message\":{\"usage\":{\"input_tokens\":0,\"output_tokens\":0}}}\n\n",
            "event: content_block_delta\n",
            "data: {\"type\":\"content_block_delta\",\"index\":0,\"delta\":{\"type\":\"text_delta\",\"text\":\"hi\"}}\n\n",
            "event: message_delta\n",
            "data: {\"type\":\"message_delta\",\"delta\":{\"stop_reason\":\"end_turn\"},\"usage\":{\"input_tokens\":23,\"cache_creation_input_tokens\":0,\"cache_read_input_tokens\":456,\"output_tokens\":9}}\n\n",
            "event: message_stop\n",
            "data: {\"type\":\"message_stop\"}\n\n"
        );
        let s = stream_chunks(futures::stream::iter(vec![
            Ok::<Bytes, reqwest::Error>(Bytes::from_static(payload.as_bytes())),
        ]));
        futures::pin_mut!(s);
        let mut done = None;
        while let Some(item) = s.next().await {
            if let Ok(StreamChunk::Done { usage, .. }) = item {
                done = Some(usage);
            }
        }
        let usage = done.expect("stream must finish with Done");
        assert_eq!(usage.input_tokens, 23);
        assert_eq!(usage.cache_read_input_tokens, 456);
        assert_eq!(usage.output_tokens, 9);
        assert_eq!(usage.cache_creation_input_tokens, 0);
    }

    #[test]
    fn usage_merge_preserves_start_values_when_delta_has_zero() {
        let mut usage = Usage {
            input_tokens: 100,
            output_tokens: 1,
            cache_read_input_tokens: 900,
            cache_creation_input_tokens: 20,
        };
        merge_usage(
            &mut usage,
            &json!({"input_tokens": 0, "output_tokens": 50, "cache_read_input_tokens": 0}),
        );
        assert_eq!(usage.input_tokens, 100);
        assert_eq!(usage.output_tokens, 50);
        assert_eq!(usage.cache_read_input_tokens, 900);
        assert_eq!(usage.cache_creation_input_tokens, 20);
    }

    /// 折叠后空内容的 assistant 消息整条跳过：真实 API 会把空 text 块判 400，
    /// 旧行为（补 `{"type":"text","text":""}`）在线上必炸。
    #[test]
    fn empty_assistant_messages_are_skipped() {
        let msgs = vec![
            Msg::user("hi"),
            // 只有 thinking 且无 signature → 折叠后为空。
            Msg::Assistant(vec![AsstPart::Thinking {
                text: "hidden".into(),
                signature: String::new(),
                ms: 0,
            }]),
            Msg::user("next"),
            // 完全空的 assistant。
            Msg::Assistant(vec![]),
            Msg::assistant("final"),
        ];
        let out = build_messages(&msgs);
        let arr = out.as_array().unwrap();
        assert_eq!(arr.len(), 3, "两个空 assistant 轮都应被跳过");
        assert_eq!(arr[0]["role"], "user");
        assert_eq!(arr[1]["role"], "user");
        assert_eq!(arr[2]["role"], "assistant");
        assert_eq!(arr[2]["content"][0]["text"], "final");
    }
}
