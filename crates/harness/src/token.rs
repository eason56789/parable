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

    /// prompt 侧计费输入：未缓存输入 + 缓存读 + 缓存写。三个桶互不重叠，
    /// 与 DeepSeek Harness 的 billedInputTokens（uncached + cacheRead + cacheWrite）同口径。
    pub fn prompt_tokens(&self) -> u64 {
        self.input_tokens
            .saturating_add(self.cache_read_input_tokens)
            .saturating_add(self.cache_creation_input_tokens)
    }

    /// 缓存命中率，0..=1：`min(1, cacheRead / promptTokens)`，promptTokens == 0 时为 0。
    /// 与 DSH 一致（stats-usage.ts 的 cacheHitRate / StatsPills 的 cacheHitPercent）；
    /// 判断「有没有读数」看 prompt_tokens() == 0，而不是这个函数返回 0。
    /// `input_tokens` 必须是不含缓存的输入（OpenAI 兼容协议已在解析层归一）。
    pub fn cache_hit_rate(&self) -> f64 {
        let denom = self.prompt_tokens();
        if denom == 0 {
            0.0
        } else {
            (self.cache_read_input_tokens as f64 / denom as f64).min(1.0)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::Usage;

    #[test]
    fn cache_hit_rate_matches_dsh_formula() {
        // prompt = uncached + read + write；命中率 = read / prompt，封顶 1。
        let u = Usage {
            input_tokens: 20_237,
            output_tokens: 525,
            cache_read_input_tokens: 39_744,
            cache_creation_input_tokens: 0,
        };
        assert_eq!(u.prompt_tokens(), 59_981);
        assert!((u.cache_hit_rate() - 39_744.0 / 59_981.0).abs() < 1e-12);

        // cache write 进分母。
        let w = Usage {
            input_tokens: 900,
            output_tokens: 0,
            cache_read_input_tokens: 0,
            cache_creation_input_tokens: 100,
        };
        assert!((w.cache_hit_rate() - 0.0).abs() < 1e-12);
        assert_eq!(w.prompt_tokens(), 1_000);

        // 没有 prompt 输入 → 0；read 超过分母（脏数据）→ 封顶 1。
        assert_eq!(Usage::default().cache_hit_rate(), 0.0);
        let dirty = Usage {
            input_tokens: 0,
            output_tokens: 0,
            cache_read_input_tokens: 120,
            cache_creation_input_tokens: 0,
        };
        assert_eq!(dirty.cache_hit_rate(), 1.0);
    }
}
