//! Tool-result spill：超大工具输出落到会话级私有文件，只把首尾预览交给模型。
//!
//! 对齐 DeepSeek Harness 的 `spill-policy` + `spill-local`：
//!  - 按估算 token 数限制内联预算（默认 12500，可用 PARABLE_SPILL_MAX_TOKENS 覆盖）；
//!  - 超出预算时保留原始顺序的首尾内容，中间省略，并附上完整结果文件路径；
//!  - 完整结果文件落在 `~/.parable/spills/session-<hash>/<random>-<tool>.txt`，
//!    文件名随机、排他创建，避免路径穿越与预置目标重定向；
//!  - 存储失败时保留原始内联结果，绝不让 spill 失败拖垮成功的工具调用。

use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

pub const DEFAULT_MAX_INLINE_TOKENS: usize = 12_500;
const CLEANUP_PERIOD_DAYS: u64 = 30;

fn max_inline_tokens() -> usize {
    std::env::var("PARABLE_SPILL_MAX_TOKENS")
        .ok()
        .and_then(|v| v.trim().parse::<usize>().ok())
        .filter(|n| *n > 0)
        .unwrap_or(DEFAULT_MAX_INLINE_TOKENS)
}

fn spills_root() -> PathBuf {
    crate::config::Config::home_dir().join("spills")
}

/// 会话 id 的短哈希（FNV-1a 64 位）：只暴露稳定目录名，不把原始 id 拼进路径。
fn session_hash(session_id: &str) -> String {
    let mut h: u64 = 0xcbf29ce484222325;
    for b in session_id.as_bytes() {
        h ^= *b as u64;
        h = h.wrapping_mul(0x100000001b3);
    }
    format!("{h:016x}")
}

/// 建议文件名转为单个安全路径段：只保留 ASCII 字母数字、`.`、`_`、`-`，
/// 并把 `.` / `..` 及空名兜底成 `result`，绝不出现分隔符或 `~`。
fn safe_segment(raw: &str) -> String {
    let mut s: String = raw
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-') {
                c
            } else {
                '_'
            }
        })
        .take(48)
        .collect();
    while s.starts_with('.') {
        s.remove(0);
    }
    if s.is_empty() {
        s = "result".into();
    }
    s
}

fn new_file_path(dir: &Path, tool_name: &str) -> PathBuf {
    let stem = safe_segment(tool_name);
    let rand = uuid::Uuid::new_v4().simple().to_string();
    dir.join(format!("{}-{}.txt", &rand[..12], stem))
}

/// 每个 token 预算对应的字符消耗：CJK 视作 1 token，其他字符视作 1/4 token。
fn char_units(c: char) -> f64 {
    let u = c as u32;
    let cjk = (0x2E80..=0x9FFF).contains(&u)
        || (0xAC00..=0xD7AF).contains(&u)
        || (0xF900..=0xFAFF).contains(&u)
        || (0xFF00..=0xFFEF).contains(&u)
        || (0x20000..=0x2A6DF).contains(&u);
    if cjk { 1.0 } else { 0.25 }
}

/// 取前缀，直到估算 token 数达到 `budget`。返回字节边界。
fn head_boundary(text: &str, budget: f64) -> usize {
    let mut used = 0.0;
    let mut end = 0usize;
    for (idx, ch) in text.char_indices() {
        let u = char_units(ch);
        if used + u > budget && idx > 0 {
            break;
        }
        used += u;
        end = idx + ch.len_utf8();
    }
    end
}

/// 取后缀，直到估算 token 数达到 `budget`。返回起始字节边界。
fn tail_boundary(text: &str, budget: f64) -> usize {
    let mut used = 0.0;
    let mut start = text.len();
    for (idx, ch) in text.char_indices().rev() {
        let u = char_units(ch);
        if used + u > budget && start < text.len() {
            break;
        }
        used += u;
        start = idx;
    }
    start
}

fn notice(path: &Path, omitted_bytes: usize) -> String {
    format!(
        "(Omitted {omitted_bytes} bytes. Full formatted result stored at: {}. Use read_file with offset/limit, or grep this path to search within it.)",
        path.display()
    )
}

/// 构造保留首尾的预览并写入完整结果文件。
///
/// 返回 `None` 表示无需 spill（预算内）或无法安全保存（保留原结果）；
/// 返回 `Some(preview)` 时模型应只看到预览，全文在文件里。
pub fn maybe_spill(session_id: &str, tool_name: &str, call_id: &str, text: &str) -> Option<String> {
    let budget = max_inline_tokens();
    if crate::token::estimate(text) <= budget {
        return None;
    }
    let root = spills_root();
    cleanup_old_once(&root);
    let dir = root.join(format!("session-{}", session_hash(session_id)));
    std::fs::create_dir_all(&dir).ok()?;
    // 随机前缀 + create_new：同一建议名不会互相覆盖，预置符号链接也无法重定向。
    let path = new_file_path(&dir, tool_name);
    let mut f = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&path)
        .ok()?;
    // 文件开头记录来源，方便用户/模型人工核对（全文内容紧随其后）。
    let header = format!(
        "# Parable tool spill\n# session: {session_id}\n# tool: {tool_name}\n# call: {call_id}\n# bytes: {}\n\n",
        text.len()
    );
    f.write_all(header.as_bytes()).ok()?;
    f.write_all(text.as_bytes()).ok()?;
    drop(f);

    let n = notice(&path, text.len());
    let n_tokens = crate::token::estimate(&n);
    if n_tokens + 12 >= budget {
        // 连提示都容不下：按 DSH 约定保留原始结果，不拿无法阅读的路径替换。
        let _ = std::fs::remove_file(&path);
        return None;
    }
    let preview_budget = (budget - n_tokens - 8) as f64;
    let head_budget = preview_budget / 2.0;
    let tail_budget = preview_budget - head_budget;
    let head_end = head_boundary(text, head_budget);
    let tail_start = tail_boundary(text, tail_budget);
    if tail_start <= head_end {
        // 理论上超预算时不会重叠；兜底保留原始内容，保证不丢信息。
        return None;
    }
    let head = &text[..head_end];
    let tail = &text[tail_start..];
    let omitted = text.len() - head_end - (text.len() - tail_start);
    Some(format!(
        "{head}\n\n[... omitted {omitted} bytes ...]\n\n{tail}\n\n{n}"
    ))
}

/// 一次性启动清理：删除超过保留期的旧 spill 普通文件与空会话目录。
/// 不跟随符号链接；任何失败都静默忽略，不影响工具调用。
fn cleanup_old_once(root: &Path) {
    static ONCE: OnceLock<()> = OnceLock::new();
    if ONCE.set(()).is_err() {
        return;
    }
    let Ok(rd) = std::fs::read_dir(root) else { return };
    let cutoff = std::time::SystemTime::now()
        .checked_sub(std::time::Duration::from_secs(CLEANUP_PERIOD_DAYS * 86_400));
    let Some(cutoff) = cutoff else { return };
    for ent in rd.flatten() {
        let p = ent.path();
        let Ok(meta) = std::fs::symlink_metadata(&p) else { continue };
        if !meta.file_type().is_dir() {
            continue;
        }
        let Ok(sub) = std::fs::read_dir(&p) else { continue };
        for f in sub.flatten() {
            let fp = f.path();
            let Ok(fm) = std::fs::symlink_metadata(&fp) else { continue };
            if !fm.file_type().is_file() {
                continue;
            }
            if let Ok(mt) = fm.modified() {
                if mt < cutoff {
                    let _ = std::fs::remove_file(&fp);
                }
            }
        }
        if std::fs::read_dir(&p).map(|mut it| it.next().is_none()).unwrap_or(false) {
            let _ = std::fs::remove_dir(&p);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn safe_segment_never_escapes() {
        let s = safe_segment("../../etc/passwd");
        assert!(!s.contains(['/', '\\', ':']) && !s.starts_with('.') && !s.is_empty());
        assert_eq!(safe_segment(".."), "result");
        assert_eq!(safe_segment(""), "result");
        assert!(!safe_segment("a/b\\c:d").contains(['/', '\\', ':']));
    }

    #[test]
    fn small_result_passes_through() {
        assert!(maybe_spill("s1", "read_file", "c1", "hello").is_none());
    }

    #[test]
    fn huge_result_spills_with_head_tail_and_exact_file() {
        let home = crate::testutil::TestHome::new("spill-huge");
        let _ = &home;
        let mut text = String::new();
        for i in 0..40_000 {
            text.push_str(&format!("line {i:05}: 你好 spill test\n"));
        }
        let out = maybe_spill("session-a", "shell_exec", "call-9", &text).expect("should spill");
        assert!(out.contains("Omitted "), "notice present");
        assert!(out.contains("Full formatted result stored at:"), "path hint present");
        assert!(out.contains("line 00000"), "head retained");
        assert!(out.contains("line 39999"), "tail retained");
        assert!(crate::token::estimate(&out) <= DEFAULT_MAX_INLINE_TOKENS + 64);
        // 从提示里取出路径，确认全文按字节完整保存（文件头之后）。
        let start = out.find("stored at: ").unwrap() + "stored at: ".len();
        let rest = &out[start..];
        let end = rest.find(". Use read_file").unwrap();
        let path = PathBuf::from(&rest[..end]);
        let disk = std::fs::read_to_string(&path).expect("spill file exists");
        assert!(disk.ends_with(&text), "full text preserved verbatim");
        assert!(disk.len() > text.len(), "header prefixed");
        let _ = std::fs::remove_dir_all(spills_root());
    }
}