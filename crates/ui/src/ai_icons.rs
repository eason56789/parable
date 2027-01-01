//! RikkaHub 模型/供应商图标库：按名称自动匹配 + 统一图标徽章渲染。
//!
//! 图标资源来自 `rikkahub/rikkahub` 的 `app/src/main/assets/icons`（AGPL-3.0，
//! 图案 originally from LobeHub Icons）；匹配顺序与规则完整移植自其
//! `AIIconMatcher.kt`。文件清单见 `ai_icons_data.rs`。

use crate::ai_icons_data::{mixed_svg, CATALOG, MONO};
use crate::util::{esc, vstr};
use serde_json::Value;

/// 是否为已导入图标库中的文件名（含扩展名）。
pub fn is_library_icon(s: &str) -> bool {
    let s = s.trim();
    !s.is_empty() && CATALOG.iter().any(|(f, _)| *f == s)
}

fn normalize_file(s: &str) -> Option<&'static str> {
    let s = s.trim();
    CATALOG.iter().find(|(f, _)| *f == s).map(|(f, _)| *f)
}

// ------------------------------------------------------------------ matcher

fn is_word_byte(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'_'
}

fn boundary_before(s: &str, idx: usize) -> bool {
    idx == 0 || !is_word_byte(s.as_bytes()[idx - 1])
}

fn boundary_after(s: &str, end: usize) -> bool {
    end >= s.len() || !is_word_byte(s.as_bytes()[end])
}

fn has_boundary_token(s: &str, pat: &str) -> bool {
    let mut from = 0;
    while let Some(rel) = s[from..].find(pat) {
        let idx = from + rel;
        let end = idx + pat.len();
        if boundary_before(s, idx) && boundary_after(s, end) {
            return true;
        }
        from = idx + 1;
        if from >= s.len() {
            break;
        }
    }
    false
}

fn has_o_digit(s: &str) -> bool {
    let b = s.as_bytes();
    b.windows(2).any(|w| w[0] == b'o' && w[1].is_ascii_digit())
}

/// `\bwanx?[\d-]`：边界后以 `wan` 开头，可跟一个 `x`，再跟数字或 `-`。
fn match_wan(s: &str) -> bool {
    let mut from = 0;
    while let Some(rel) = s[from..].find("wan") {
        let idx = from + rel;
        let mut end = idx + 3;
        if boundary_before(s, idx) {
            let bytes = s.as_bytes();
            if end < s.len() && bytes[end] == b'x' {
                end += 1;
            }
            if end < s.len() && (bytes[end].is_ascii_digit() || bytes[end] == b'-') {
                return true;
            }
        }
        from = idx + 1;
        if from >= s.len() {
            break;
        }
    }
    false
}

/// `\bhy(\b|\d)`。
fn match_hy(s: &str) -> bool {
    let mut from = 0;
    while let Some(rel) = s[from..].find("hy") {
        let idx = from + rel;
        let end = idx + 2;
        if boundary_before(s, idx) {
            if end >= s.len() {
                return true;
            }
            let b = s.as_bytes()[end];
            if !is_word_byte(b) || b.is_ascii_digit() {
                return true;
            }
        }
        from = idx + 1;
        if from >= s.len() {
            break;
        }
    }
    false
}

/// `meta\b`。
fn match_meta(s: &str) -> bool {
    let mut from = 0;
    while let Some(rel) = s[from..].find("meta") {
        let idx = from + rel;
        if boundary_after(s, idx + 4) {
            return true;
        }
        from = idx + 1;
        if from >= s.len() {
            break;
        }
    }
    false
}

/// `(?<!o)llama`。
fn match_llama(s: &str) -> bool {
    let mut from = 0;
    while let Some(rel) = s[from..].find("llama") {
        let idx = from + rel;
        if idx == 0 || s.as_bytes()[idx - 1] != b'o' {
            return true;
        }
        from = idx + 1;
        if from >= s.len() {
            break;
        }
    }
    false
}

/// `\bsean\s*ai`。
fn match_sean_ai(s: &str) -> bool {
    let mut from = 0;
    while let Some(rel) = s[from..].find("sean") {
        let idx = from + rel;
        if boundary_before(s, idx) {
            let mut rest = &s[idx + 4..];
            rest = rest.trim_start_matches(|c: char| c.is_whitespace());
            if rest.starts_with("ai") {
                return true;
            }
        }
        from = idx + 1;
        if from >= s.len() {
            break;
        }
    }
    false
}

/// `command-.+`。
fn match_command(s: &str) -> bool {
    let mut from = 0;
    while let Some(rel) = s[from..].find("command-") {
        let idx = from + rel;
        if idx + 8 < s.len() {
            return true;
        }
        from = idx + 1;
        if from >= s.len() {
            break;
        }
    }
    false
}

/// `thinking.?machines`。
fn match_thinking_machines(s: &str) -> bool {
    let mut from = 0;
    while let Some(rel) = s[from..].find("thinking") {
        let idx = from + rel;
        let rest = &s[idx + 8..];
        if rest.starts_with("machines") {
            return true;
        }
        if let Some(ch) = rest.chars().next() {
            if rest[ch.len_utf8()..].starts_with("machines") {
                return true;
            }
        }
        from = idx + 1;
        if from >= s.len() {
            break;
        }
    }
    false
}

/// `fish.?audio`。
fn match_fish_audio(s: &str) -> bool {
    let mut from = 0;
    while let Some(rel) = s[from..].find("fish") {
        let idx = from + rel;
        let rest = &s[idx + 4..];
        if rest.starts_with("audio") {
            return true;
        }
        if let Some(ch) = rest.chars().next() {
            if rest[ch.len_utf8()..].starts_with("audio") {
                return true;
            }
        }
        from = idx + 1;
        if from >= s.len() {
            break;
        }
    }
    false
}

/// `\b(ling|ring)(?![a-z])`。
fn match_ling(s: &str) -> bool {
    for pat in ["ling", "ring"] {
        let mut from = 0;
        while let Some(rel) = s[from..].find(pat) {
            let idx = from + rel;
            let end = idx + pat.len();
            if boundary_before(s, idx) {
                let next_ok = end >= s.len() || !s.as_bytes()[end].is_ascii_lowercase();
                if next_ok {
                    return true;
                }
            }
            from = idx + 1;
            if from >= s.len() {
                break;
            }
        }
    }
    false
}

fn contains_any(s: &str, pats: &[&str]) -> bool {
    pats.iter().any(|p| s.contains(p))
}

/// 移植自 RikkaHub `computeAIIconByName(name)`，规则顺序与原实现一致。
pub fn match_name(name: &str) -> Option<&'static str> {
    let lower = name.trim().to_lowercase();
    if lower.is_empty() {
        return None;
    }
    let s = lower.as_str();
    let hit = |file: &'static str| Some(file);
    if contains_any(s, &["gpt", "openai"]) || has_o_digit(s) {
        return hit("openai.svg");
    }
    if contains_any(s, &["gemini", "nano-banana"]) {
        return hit("gemini-color.svg");
    }
    if s.contains("google") {
        return hit("google-color.svg");
    }
    if s.contains("claude") {
        return hit("claude-color.svg");
    }
    if s.contains("anthropic") {
        return hit("anthropic.svg");
    }
    if s.contains("deepseek") {
        return hit("deepseek-color.svg");
    }
    if s.contains("grok") {
        return hit("xai.svg");
    }
    if contains_any(s, &["qwen", "qwq", "qvq", "happywan"]) || match_wan(s) {
        return hit("qwen-color.svg");
    }
    if contains_any(s, &["doubao", "豆包", "火山"]) {
        return hit("doubao-color.svg");
    }
    if s.contains("openrouter") {
        return hit("openrouter.svg");
    }
    if contains_any(s, &["zhipu", "智谱", "glm"]) {
        return hit("zhipu-color.svg");
    }
    if s.contains("mistral") {
        return hit("mistral-color.svg");
    }
    if match_meta(s) || match_llama(s) || s.contains("muse") {
        return hit("meta-color.svg");
    }
    if contains_any(s, &["hunyuan", "tencent"]) || match_hy(s) {
        return hit("hunyuan-color.svg");
    }
    if s.contains("gemma") {
        return hit("gemma-color.svg");
    }
    if s.contains("perplexity") {
        return hit("perplexity-color.svg");
    }
    if contains_any(s, &["aliyun", "阿里云", "百炼"]) {
        return hit("alibabacloud-color.svg");
    }
    if contains_any(s, &["bytedance", "火山"]) {
        return hit("bytedance-color.svg");
    }
    if contains_any(s, &["silicon", "硅基"]) {
        return hit("siliconflow.svg");
    }
    if s.contains("aihubmix") {
        return hit("aihubmix-color.svg");
    }
    if contains_any(s, &["naapi", "钠api", "鈉api"]) {
        return hit("naapi-color.svg");
    }
    if s.contains("sta1n") {
        return hit("sta1n.png");
    }
    if contains_any(s, &["小力孩", "ygxnhzy"]) {
        return hit("xiaolihai.png");
    }
    if contains_any(s, &["seanaiai", "入梦"]) || match_sean_ai(s) {
        return hit("seanai-color.svg");
    }
    if contains_any(s, &["砂糖酒馆", "ota1245"]) {
        return hit("shatang.png");
    }
    if contains_any(s, &["新希望", "xinxiwang"]) {
        return hit("xinxiwang.png");
    }
    if s.contains("ollama") {
        return hit("ollama.svg");
    }
    if s.contains("github") {
        return hit("github.svg");
    }
    if s.contains("cloudflare") {
        return hit("cloudflare-color.svg");
    }
    if s.contains("minimax") {
        return hit("minimax-color.svg");
    }
    if s.contains("xai") {
        return hit("xai.svg");
    }
    if s.contains("juhenext") {
        return hit("juhenext.png");
    }
    if contains_any(s, &["kimi", "k3"]) {
        return hit("kimi-color.svg");
    }
    if contains_any(s, &["moonshot", "月之暗面"]) {
        return hit("moonshot.svg");
    }
    if s.contains("302") {
        return hit("302ai.svg");
    }
    if contains_any(s, &["step", "阶跃"]) {
        return hit("stepfun-color.svg");
    }
    if contains_any(s, &["intern", "书生"]) {
        return hit("internlm-color.svg");
    }
    if s.contains("cohere") || match_command(s) {
        return hit("cohere-color.svg");
    }
    if s.contains("tavern") {
        return hit("tavern.png");
    }
    if s.contains("cerebras") {
        return hit("cerebras-color.svg");
    }
    if contains_any(s, &["nvidia", "nemotron", "英伟达"]) {
        return hit("nvidia-color.svg");
    }
    if contains_any(s, &["sensenova", "sensetime", "sensechat", "商汤", "日日新"]) {
        return hit("sensenova-color.svg");
    }
    if contains_any(s, &["ppio", "派欧"]) {
        return hit("ppio-color.svg");
    }
    if s.contains("vercel") {
        return hit("vercel.svg");
    }
    if s.contains("groq") {
        return hit("groq.svg");
    }
    if contains_any(s, &["tokenpony", "小马算力"]) {
        return hit("tokenpony.svg");
    }
    if match_thinking_machines(s) || s.contains("inkling") {
        return hit("thinkingmachines.svg");
    }
    if match_ling(s) || s.contains("百灵") {
        return hit("ling.png");
    }
    if contains_any(s, &["mimo", "xiaomi", "小米"]) {
        return hit("xiaomimimo.svg");
    }
    if s.contains("longcat") {
        return hit("longcat-color.svg");
    }
    if s.contains("elevenlabs") {
        return hit("elevenlabs.svg");
    }
    if contains_any(s, &["fishaudio"]) || match_fish_audio(s) {
        return hit("fish-audio.svg");
    }
    if contains_any(s, &["rikka", "auto"]) {
        return hit("rikkahub.svg");
    }
    if s.contains("linkup") {
        return hit("linkup.png");
    }
    if s.contains("bing") {
        return hit("bing.png");
    }
    if s.contains("tavily") {
        return hit("tavily.png");
    }
    if s.contains("exa") {
        return hit("exa.png");
    }
    if s.contains("brave") {
        return hit("brave.svg");
    }
    if contains_any(s, &["metaso", "秘塔"]) {
        return hit("metaso.svg");
    }
    if s.contains("firecrawl") {
        return hit("firecrawl.svg");
    }
    if s.contains("jina") {
        return hit("jina.svg");
    }
    if s.contains("searxng") {
        return hit("searxng.svg");
    }
    if s.contains("anysearch") {
        return hit("anysearch-color.svg");
    }
    None
}

// ------------------------------------------------------------------ resolution

pub fn color_of(p: &Value) -> String {
    let c = vstr(p, "color");
    if c.trim().is_empty() {
        "#4d6bfe".to_string()
    } else {
        c
    }
}

fn url_host(url: &str) -> String {
    let u = url.trim();
    if u.is_empty() {
        return String::new();
    }
    let rest = u.split("://").nth(1).unwrap_or(u);
    let host = rest.split('/').next().unwrap_or("");
    let host = host.split('@').next().unwrap_or(host);
    let host = host.split(':').next().unwrap_or(host);
    let host = host.trim_start_matches("www.");
    host.to_string()
}

/// 供应商显式选中的图标（库内文件名）；否则按名称 / id / 域名自动匹配。
pub fn provider_icon(p: &Value) -> Option<&'static str> {
    if let Some(f) = normalize_file(&vstr(p, "icon")) {
        return Some(f);
    }
    for cand in [vstr(p, "name"), vstr(p, "id"), url_host(&vstr(p, "base_url"))] {
        if let Some(f) = match_name(&cand) {
            return Some(f);
        }
    }
    None
}

/// 模型图标：供应商显式选中优先；否则先按模型名 / id 匹配，再回退到供应商。
pub fn model_icon(p: &Value, label: &str, id: &str) -> Option<&'static str> {
    if let Some(f) = normalize_file(&vstr(p, "icon")) {
        return Some(f);
    }
    let slug = id.rsplit('/').next().unwrap_or(id);
    for cand in [label, id, slug] {
        if let Some(f) = match_name(cand) {
            return Some(f);
        }
    }
    provider_icon(p)
}

fn first_letter(name: &str) -> String {
    name.trim()
        .chars()
        .next()
        .map(|c| c.to_uppercase().to_string())
        .unwrap_or_else(|| "A".to_string())
}

fn fallback_letter(p: &Value, name: &str) -> String {
    let raw = vstr(p, "icon");
    let raw = raw.trim();
    if !raw.is_empty() && !is_library_icon(raw) {
        return first_letter(raw);
    }
    first_letter(name)
}

/// 图标内部节点：单色 SVG 用 CSS mask 跟随主题；混色 SVG 内联；其余走 `/ai-icons/`。
pub fn icon_inner(file: &str) -> String {
    if MONO.iter().any(|x| *x == file) {
        let url = format!("/ai-icons/{file}");
        return format!(
            "<span class=\"ai-mask\" style=\"-webkit-mask-image:url('{url}');mask-image:url('{url}')\"></span>"
        );
    }
    if let Some(svg) = mixed_svg(file) {
        return svg.to_string();
    }
    format!("<img src=\"/ai-icons/{file}\" alt=\"\" draggable=\"false\" decoding=\"async\">")
}

fn badge(
    file: Option<&'static str>,
    color: &str,
    letter: &str,
    class_extra: &str,
    attrs: &str,
) -> String {
    let attr = if attrs.trim().is_empty() {
        String::new()
    } else {
        format!(" {}", attrs.trim())
    };
    match file {
        Some(f) => format!(
            "<span class=\"mp-ic mp-ic-lib{}\" style=\"--ic-bg:{}\"{}>{}</span>",
            class_extra,
            esc(color),
            attr,
            icon_inner(f)
        ),
        None => format!(
            "<span class=\"mp-ic{}\" style=\"background:{}\"{}>{}</span>",
            class_extra,
            esc(color),
            attr,
            esc(letter)
        ),
    }
}

pub fn provider_badge(p: &Value, class_extra: &str, attrs: &str) -> String {
    let color = color_of(p);
    let letter = fallback_letter(p, &vstr(p, "name"));
    badge(provider_icon(p), &color, &letter, class_extra, attrs)
}

pub fn model_badge(p: &Value, label: &str, id: &str, class_extra: &str, attrs: &str) -> String {
    let color = color_of(p);
    let letter = fallback_letter(p, &vstr(p, "name"));
    badge(model_icon(p, label, id), &color, &letter, class_extra, attrs)
}

/// 图标选择弹层里使用的库内图标预览（中性底色）。
pub fn library_badge(file: &str) -> String {
    if let Some(f) = normalize_file(file) {
        badge(Some(f), "#64748b", "", "", "")
    } else {
        badge(None, "#64748b", "A", "", "")
    }
}

#[cfg(test)]
mod tests {
    use super::match_name;

    #[test]
    fn rikkahub_matcher_cases() {
        for name in ["Sean AI", "SeanAI", "入梦 Flash"] {
            assert_eq!(match_name(name), Some("seanai-color.svg"), "{name}");
        }
        for name in ["Inkling-2-Mini", "thinkingmachines/inkling-2", "Thinking Machines"] {
            assert_eq!(match_name(name), Some("thinkingmachines.svg"), "{name}");
        }
        for name in ["Ling-1T", "ling-flash-2.0", "inclusionAI/Ling-mini-2.0", "Ring-1T", "ring 2", "百灵"] {
            assert_eq!(match_name(name), Some("ling.png"), "{name}");
        }
        for name in ["Inkling-2-Mini", "spring-model", "scoring-v1", "kling-v2", "lingo-7b"] {
            assert_ne!(match_name(name), Some("ling.png"), "{name}");
        }
        assert_eq!(match_name("AnySearch"), Some("anysearch-color.svg"));
        assert_eq!(match_name("GLM-4.7"), Some("zhipu-color.svg"));
        assert_eq!(match_name("MiMo-V2.6-Flash Free"), Some("xiaomimimo.svg"));
        assert_eq!(match_name("Nemotron 3.5 Super VL Free"), Some("nvidia-color.svg"));
        assert_eq!(match_name("Hy4.1 flash Free"), Some("hunyuan-color.svg"));
        assert_eq!(match_name("DeepSeek V4.1 Flash Free"), Some("deepseek-color.svg"));
        assert_eq!(match_name("Ollama"), Some("ollama.svg"));
        assert_eq!(match_name("OpenCode 免费模型"), None);
    }

    #[test]
    fn all_catalog_icons_are_reachable_by_a_rule() {
        // 每个图标至少在匹配表中出现一次（与 RikkaHub 的 63 个图标一一对应）。
        let names = [
            "openai", "gemini", "google", "claude", "anthropic", "deepseek", "grok", "qwen",
            "doubao", "openrouter", "zhipu", "mistral", "meta", "hunyuan", "gemma", "perplexity",
            "aliyun", "bytedance", "silicon", "aihubmix", "naapi", "sta1n", "小力孩", "sean ai",
            "砂糖酒馆", "新希望", "ollama", "github", "cloudflare", "minimax", "xai", "juhenext",
            "kimi", "moonshot", "302", "step", "intern", "cohere", "tavern", "cerebras", "nvidia",
            "sensenova", "ppio", "vercel", "groq", "tokenpony", "thinking machines", "ling",
            "xiaomi", "longcat", "elevenlabs", "fish audio", "rikka", "linkup", "bing", "tavily",
            "exa", "brave", "metaso", "firecrawl", "jina", "searxng", "anysearch",
        ];
        let mut seen: Vec<&str> = names.iter().filter_map(|n| match_name(n)).collect();
        seen.sort_unstable();
        seen.dedup();
        let missing: Vec<&str> = crate::ai_icons_data::CATALOG
            .iter()
            .map(|(f, _)| *f)
            .filter(|f| !seen.contains(f))
            .collect();
        // RikkaHub 的匹配表把 grok 映射到 xai.svg，grok.svg 本身仍会导入并在图标选择器里可选。
        assert_eq!(missing, vec!["grok.svg"]);
        assert_eq!(seen.len(), crate::ai_icons_data::CATALOG.len() - 1);
    }
}
