//! Cheap token estimation.
//!
//! When a provider reports real usage we use that. For measuring *context size
//! before* a call we fall back to a heuristic: CJK characters are roughly one
//! token each in most tokenizers, latin text is roughly one token per 4 chars.

pub fn estimate(text: &str) -> usize {
    let mut cjk = 0usize;
    let mut other = 0usize;
    for ch in text.chars() {
        let c = ch as u32;
        if c >= 0x2E80 && c <= 0x9FFF
            || c >= 0xAC00 && c <= 0xD7AF // 韩文音节 Hangul syllables
            || c >= 0xF900 && c <= 0xFAFF
            || c >= 0xFF00 && c <= 0xFFEF
            || c >= 0x20000 && c <= 0x2A6DF // CJK 扩展 B
        {
            cjk += 1;
        } else {
            other += 1;
        }
    }
    // 1 token per CJK char, ~4 latin chars per token.
    cjk + (other + 3) / 4
}

#[derive(Debug, Clone, Default, serde::Serialize, serde::Deserialize)]
pub struct Usage {
    /// 未缓存的输入 token。所有 provider 在解析时都把「prompt/input 总量」
    /// 减去「缓存命中/写入」再写到这里，因此下面几个字段可以直接相加。
    pub input_tokens: u64,
    pub output_tokens: u64,
    #[serde(default)]
    pub cache_read_input_tokens: u64,
    #[serde(default)]
    pub cache_creation_input_tokens: u64,
}

impl Usage {
    pub fn add(&mut self, other: &Usage) {
        // WEB-6：饱和求和，release 下不回绕、debug 下不溢出 panic，与 UsageRecord::total 口径对齐。
        self.input_tokens = self.input_tokens.saturating_add(other.input_tokens);
        self.output_tokens = self.output_tokens.saturating_add(other.output_tokens);
        self.cache_read_input_tokens = self
            .cache_read_input_tokens
            .saturating_add(other.cache_read_input_tokens);
        self.cache_creation_input_tokens = self
            .cache_creation_input_tokens
            .saturating_add(other.cache_creation_input_tokens);
    }

    pub fn total(&self) -> u64 {
        self.input_tokens
            .saturating_add(self.output_tokens)
            .saturating_add(self.cache_read_input_tokens)
            .saturating_add(self.cache_creation_input_tokens)
    }

    /// Fraction of input tokens that were served from cache, 0..1.
    /// `input_tokens` 必须是不含缓存的输入（OpenAI 兼容协议已在解析层归一）。
    pub fn cache_hit_rate(&self) -> f64 {
        let denom = self
            .input_tokens
            .saturating_add(self.cache_read_input_tokens)
            .saturating_add(self.cache_creation_input_tokens);
        if denom == 0 {
            0.0
        } else {
            self.cache_read_input_tokens as f64 / denom as f64
        }
    }
}
