//! Fetching the model catalogue from an upstream provider.
//!
//! Different providers expose it differently, but the common shapes are:
//!   - OpenAI-compatible: `GET {base}/v1/models` → `{"data":[{"id":…}]}`
//!   - Anthropic:        `GET {base}/v1/models` → `{"data":[{"id":…}]}`
//!   - Ollama:           `GET {base}/api/tags`   → `{"models":[{"name":…}]}`
//!
//! We try the shapes in turn and return whatever the upstream gives us, so
//! the settings page can offer "import from upstream" for any provider the
//! user configured.

use crate::config::ProviderConfig;
use crate::error::HarnessError;
use serde::Serialize;
use serde_json::Value;

/// B-40：模型目录响应体上限 10MB，防异常上游把内存打满。
const MAX_MODEL_LIST_BYTES: usize = 10 * 1024 * 1024;

/// One model the upstream advertises.
#[derive(Debug, Clone, Serialize)]
pub struct UpstreamModel {
    /// The id to send in requests.
    pub id: String,
    /// Display name, when the upstream provides one.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    /// Context window, when the upstream reports it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub context: Option<u64>,
    /// Whether the model accepts images.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub vision: Option<bool>,
    /// Whether the upstream marks it as a reasoning model.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub thinking: Option<bool>,
    /// Reasoning effort levels (low → high) advertised/detected for this model.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub levels: Option<Vec<String>>,
    /// Anything else the upstream said (raw entry), for the UI to show.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub raw: Option<Value>,
}

/// Fetch the model list for one provider.
pub async fn list_upstream(cfg: &ProviderConfig) -> Result<Vec<UpstreamModel>, HarnessError> {
    // OpenCode 免费通道：目录在专属端点（免鉴权），形状同 OpenAI 列表
    // 加 cost/capabilities 扩展字段，解析走 opencode_free 的专用过滤
    // （只留免费且支持 chat 的模型）。
    if cfg.api == "opencode-free" {
        return crate::provider::opencode_free::list_free_models().await;
    }
    let client = reqwest::Client::builder()
        .connect_timeout(std::time::Duration::from_secs(15))
        .timeout(std::time::Duration::from_secs(30))
        .build()?;
    let base = cfg.base_url.trim_end_matches('/').to_string();
    if base.is_empty() {
        return Err(HarnessError::Config("Base URL is empty".into()));
    }
    if cfg.key.trim().is_empty() {
        return Err(HarnessError::Config("API Key is empty".into()));
    }

    // Try each known catalogue endpoint; the first that answers wins.
    // B-39：key 含非法头部字符时直接报错，不发无鉴权请求。
    let auth = bearer(&cfg.key)?;
    let candidates: Vec<(String, reqwest::header::HeaderMap)> = vec![
        (format!("{base}/v1/models"), auth.clone()),
        (format!("{base}/api/tags"), auth.clone()),
        (format!("{base}/models"), auth),
    ];

    let mut last_err = String::new();
    for (url, headers) in candidates {
        match client.get(&url).headers(headers).send().await {
            Ok(resp) => {
                let status = resp.status();
                let bytes = resp.bytes().await.unwrap_or_default();
                if bytes.len() > MAX_MODEL_LIST_BYTES {
                    last_err = format!("response too large ({} bytes)", bytes.len());
                    continue;
                }
                let text = String::from_utf8_lossy(&bytes).into_owned();
                if !status.is_success() {
                    last_err = format!("HTTP {status}");
                    continue;
                }
                match parse_models(&text) {
                    Some(mut models) if !models.is_empty() => {
                        enrich_levels(cfg, &mut models);
                        return Ok(models);
                    }
                    _ => {
                        last_err = "response had no model list".into();
                        continue;
                    }
                }
            }
            Err(e) => {
                last_err = e.to_string();
                continue;
            }
        }
    }
    Err(HarnessError::Config(format!(
        "could not list models from upstream: {last_err}"
    )))
}

fn bearer(key: &str) -> Result<reqwest::header::HeaderMap, HarnessError> {
    let mut h = reqwest::header::HeaderMap::new();
    let value = format!("Bearer {key}")
        .parse::<reqwest::header::HeaderValue>()
        .map_err(|_| {
            HarnessError::Config("API Key 含非法头部字符，无法构造 Authorization".into())
        })?;
    h.insert("authorization", value);
    h.insert("content-type", reqwest::header::HeaderValue::from_static("application/json"));
    Ok(h)
}

/// DeepSeek 的模型目录不返回推理档位；按官方协议补成 low/high/max（Off 由
/// 聊天 UI / 请求层统一补），避免自动导入后只落到通用 low/high 两档。
fn enrich_levels(cfg: &ProviderConfig, models: &mut [UpstreamModel]) {
    let ds_provider = crate::config::provider_is_deepseek(cfg);
    for m in models.iter_mut() {
        let is_ds = ds_provider || m.id.to_ascii_lowercase().contains("deepseek");
        if !is_ds {
            continue;
        }
        if m.thinking.is_none() {
            m.thinking = Some(true);
        }
        if m.levels.is_none() {
            m.levels = Some(
                crate::config::DEEPSEEK_THINKING_LEVELS
                    .iter()
                    .map(|s| s.to_string())
                    .collect(),
            );
        }
    }
}

/// Parse the shapes providers use for their catalogue.
fn parse_models(text: &str) -> Option<Vec<UpstreamModel>> {
    let v: Value = serde_json::from_str(text).ok()?;

    // OpenAI / Anthropic: {"data":[{"id":"…"}]}
    if let Some(arr) = v.get("data").and_then(|d| d.as_array()) {
        let out: Vec<UpstreamModel> = arr.iter().filter_map(entry_to_model).collect();
        if !out.is_empty() {
            return Some(out);
        }
    }
    // Ollama: {"models":[{"name":"…"}]}
    if let Some(arr) = v.get("models").and_then(|d| d.as_array()) {
        let out: Vec<UpstreamModel> = arr.iter().filter_map(entry_to_model).collect();
        if !out.is_empty() {
            return Some(out);
        }
    }
    // Bare array: [{"id":"…"}]
    if let Some(arr) = v.as_array() {
        let out: Vec<UpstreamModel> = arr.iter().filter_map(entry_to_model).collect();
        if !out.is_empty() {
            return Some(out);
        }
    }
    None
}

fn entry_to_model(m: &Value) -> Option<UpstreamModel> {
    let id = m
        .get("id")
        .and_then(|v| v.as_str())
        .or_else(|| m.get("name").and_then(|v| v.as_str()))?
        .to_string();
    if id.is_empty() {
        return None;
    }
    let name = m
        .get("name")
        .and_then(|v| v.as_str())
        .filter(|s| !s.is_empty() && *s != id)
        .map(|s| s.to_string());
    let context = m
        .get("context_length")
        .or_else(|| m.get("context_window"))
        .or_else(|| m.get("max_context_length"))
        .and_then(|v| v.as_u64());
    let vision = m
        .get("vision")
        .or_else(|| m.get("supports_vision"))
        .or_else(|| m.get("capabilities"))
        .and_then(|v| v.as_bool())
        .or_else(|| {
            m.get("capabilities")
                .and_then(|c| c.get("vision"))
                .and_then(|v| v.as_bool())
        });
    let thinking = m
        .get("thinking")
        .or_else(|| m.get("supports_thinking"))
        .or_else(|| m.get("reasoning"))
        .and_then(|v| v.as_bool());
    let levels = m
        .get("levels")
        .or_else(|| m.get("reasoning_efforts"))
        .or_else(|| m.get("thinking_levels"))
        .and_then(|v| v.as_array())
        .map(|arr| {
            arr.iter()
                .filter_map(|x| x.as_str())
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty())
                .take(3)
                .collect::<Vec<_>>()
        })
        .filter(|v: &Vec<String>| !v.is_empty());
    Some(UpstreamModel {
        id,
        name,
        context,
        vision,
        thinking,
        levels,
        raw: Some(m.clone()),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_openai_shape() {
        let v = r#"{"data":[{"id":"gpt-4o","context_length":128000},{"id":"gpt-4o-mini"}]}"#;
        let m = parse_models(v).expect("must parse");
        assert_eq!(m.len(), 2);
        assert_eq!(m[0].id, "gpt-4o");
        assert_eq!(m[0].context, Some(128000));
        assert_eq!(m[1].context, None);
    }

    #[test]
    fn parses_ollama_shape() {
        let v = r#"{"models":[{"name":"qwen3-coder:8b"},{"name":"llama3"}]}"#;
        let m = parse_models(v).expect("must parse");
        assert_eq!(m.len(), 2);
        assert_eq!(m[0].id, "qwen3-coder:8b");
    }

    #[test]
    fn parses_bare_array() {
        let v = r#"[{"id":"a"},{"id":"b"}]"#;
        let m = parse_models(v).expect("must parse");
        assert_eq!(m.len(), 2);
    }

    #[test]
    fn deepseek_catalog_models_get_low_high_max_levels() {
        let cfg: ProviderConfig = serde_json::from_value(serde_json::json!({
            "id": "deepseek", "name": "DeepSeek", "api": "openai",
            "key": "k", "base_url": "https://api.deepseek.com",
            "models": []
        }))
        .unwrap();
        let mut models = parse_models(r#"{"data":[{"id":"deepseek-flash"},{"id":"deepseek-v4"}]}"#).unwrap();
        enrich_levels(&cfg, &mut models);
        for m in &models {
            assert_eq!(m.thinking, Some(true));
            assert_eq!(
                m.levels.as_deref(),
                Some(
                    &[
                        "low".to_string(),
                        "high".to_string(),
                        "max".to_string()
                    ][..]
                )
            );
        }
        let upstream_levels =
            parse_models(r#"{"data":[{"id":"x","levels":["minimal","high"]}]}"#).unwrap();
        assert_eq!(
            upstream_levels[0].levels.as_deref(),
            Some(&["minimal".to_string(), "high".to_string()][..])
        );
    }

    #[test]
    fn rejects_non_model_payloads() {
        assert!(parse_models(r#"{"error":"nope"}"#).is_none());
        assert!(parse_models("not json").is_none());
    }
}
