//! `glob` and `grep`, both `.gitignore`-aware via the `ignore` crate.
//!
//! Windows 上的性能要点（v0.5.30）：
//! - 工作区根往往不是 git 仓库（`D:\Parable\workspace` 下挂着多个子仓库），
//!   `ignore` 默认 `require_git(true)` 会让子目录 `.gitignore` 全部失效，
//!   把 `parable\target`（6.6 万文件）、`node_modules`（2.5 万文件）全扫一遍。
//! - 再加一道目录名硬剪枝 + 多线程并行遍历（`build_parallel`），
//!   `glob` 从 66 秒降到 1 秒内；`grep` 读文件前先嗅探头部跳过二进制。

use super::*;
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::Mutex;

/// 依赖 / 构建产物 / VCS 目录名：这些目录动辄几万个文件（例如
/// `parable\target` 单目录 6.6 万文件、`node_modules` 2.5 万文件），在
/// Windows 上全量遍历一次要几十秒，还会把同一轮排在后面的 bash 工具堵死。
/// 默认整棵剪掉；调用方显式把 `path` 指进这些目录（depth 0）时仍然照常搜索。
fn is_heavy_dir(name: &str) -> bool {
    matches!(
        name,
        ".git"
            | ".hg"
            | ".svn"
            | "node_modules"
            | "bower_components"
            | "target"
            | ".venv"
            | "venv"
            | "__pycache__"
            | ".next"
            | ".nuxt"
            | ".output"
            | ".turbo"
            | ".parcel-cache"
            | ".gradle"
            | ".pytest_cache"
            | ".mypy_cache"
            | ".ruff_cache"
    )
}

/// 统一的遍历器，glob / grep 共用：
/// - `require_git(false)`：工作区根常常不是 git 仓库（比如 `D:\Parable\workspace`
///   下面挂着多个子仓库），默认配置下子目录里的 `.gitignore` 不生效，会把
///   `target/`、`node_modules/` 全部扫一遍；关掉「必须在 git 仓库内」后，
///   子目录 `.gitignore` 正常生效。
/// - `filter_entry` 再加一道硬剪枝：没写 `.gitignore` 也照样跳过重目录。
/// - `same_file_system(true)`：不跨挂载点 / Windows junction，防环路。
fn walker(root: &Path) -> ignore::WalkBuilder {
    let mut wb = ignore::WalkBuilder::new(root);
    wb.hidden(false)
        .follow_links(false)
        .same_file_system(true)
        .require_git(false)
        .filter_entry(|e| {
            if e.depth() == 0 {
                return true; // root 本身（哪怕就在 node_modules 里）不剪
            }
            let is_dir = e.file_type().map(|t| t.is_dir()).unwrap_or(false);
            if !is_dir {
                return true;
            }
            match e.file_name().to_str() {
                Some(name) => !is_heavy_dir(name),
                None => true,
            }
        });
    wb
}

pub fn glob(root: &Path, pattern: &str) -> Result<ToolOutcome, HarnessError> {
    use globset::GlobBuilder;
    let glob = GlobBuilder::new(pattern)
        // Windows 文件系统不区分大小写，`**/*Three*.js` 应能命中 `three.js`
        .case_insensitive(cfg!(windows))
        .build()
        .map_err(|e| HarnessError::Tool(format!("invalid glob `{pattern}`: {e}")))?;
    let matcher = glob.compile_matcher();
    let abs_pattern = pattern.starts_with('/') || pattern.as_bytes().get(1) == Some(&b':');

    let hits: Mutex<Vec<String>> = Mutex::new(Vec::new());
    let scanned = AtomicUsize::new(0);
    let stop = AtomicBool::new(false);

    // `build_parallel`：ignore 会把子目录分发到线程池，多核并行遍历。
    walker(root).build_parallel().run(|| {
        let matcher = matcher.clone();
        let hits = &hits;
        let scanned = &scanned;
        let stop = &stop;
        Box::new(move |result| {
            if stop.load(Ordering::Relaxed) {
                return ignore::WalkState::Quit;
            }
            let Ok(entry) = result else { return ignore::WalkState::Continue };
            // `file_type()` 直接用 readdir 带回来的类型，不再为每个条目多打一次
            // `path.is_file()` 的 stat 系统调用。
            let Some(ft) = entry.file_type() else { return ignore::WalkState::Continue };
            if !ft.is_file() {
                return ignore::WalkState::Continue;
            }
            let n = scanned.fetch_add(1, Ordering::Relaxed) + 1;
            if n > 60_000 {
                stop.store(true, Ordering::Relaxed);
                return ignore::WalkState::Quit;
            }
            let path = entry.path();
            let rel = path.strip_prefix(root).unwrap_or(path);
            let rel_s = rel.to_string_lossy().replace('\\', "/");
            if matcher.is_match(&rel_s) || (abs_pattern && matcher.is_match(path)) {
                let mut h = hits.lock().unwrap_or_else(|e| e.into_inner());
                if h.len() >= 500 {
                    stop.store(true, Ordering::Relaxed);
                    return ignore::WalkState::Quit;
                }
                h.push(rel_s);
                if h.len() >= 500 {
                    stop.store(true, Ordering::Relaxed);
                }
            }
            ignore::WalkState::Continue
        })
    });

    let mut hits = hits.into_inner().unwrap_or_else(|e| e.into_inner());
    hits.sort();

    let mut model = format!("{} matches for `{pattern}`:\n", hits.len());
    for h in hits.iter().take(500) {
        model.push_str(&format!("  {h}\n"));
    }
    if hits.len() > 500 {
        model.push_str("… (capped at 500)\n");
    }
    if hits.is_empty() {
        model = format!("No files matched `{pattern}` under {}", root.display());
    }

    Ok(ToolOutcome {
        ok: true,
        title: format!("Glob `{pattern}` · {} matches", hits.len()),
        display: DisplayKind::Plain(model.clone()),
        for_model: model,
    })
}

pub fn grep(
    root: &Path,
    pattern: &str,
    glob_filter: Option<&str>,
    ignore_case: bool,
    max_results: usize,
) -> Result<ToolOutcome, HarnessError> {
    use regex::RegexBuilder;
    // P2 资源上限兜底:调用方(file_tools.rs)对 max_results clamp 到 2000,这里再加
    // 一层绝对上限——条数 5000 / 结果总字节 2MB。宽泛 pattern(如 `.`)扫大
    // 仓库时,光靠 max_results 仍可能把上下文撑爆;两道线任一触顶即停,
    // 并在结果尾注明 truncated。
    const ABS_MAX_HITS: usize = 5000;
    const ABS_MAX_BYTES: usize = 2 * 1024 * 1024;
    // max_results=0 会让"结果 >= 上限"永远成立,首轮就 cap 且提示荒谬的
    // "capped at 0 results"——归一成默认值。
    let max_results = if max_results == 0 { 200 } else { max_results };
    let mut builder = RegexBuilder::new(pattern);
    builder.case_insensitive(ignore_case);
    let re = builder
        .build()
        .map_err(|e| HarnessError::Tool(format!("invalid regular expression `{pattern}`: {e}")))?;

    let gm = match glob_filter {
        Some(g) if !g.is_empty() => Some(
            globset::Glob::new(g)
                .map_err(|e| HarnessError::Tool(format!("invalid glob `{g}`: {e}")))?
                .compile_matcher(),
        ),
        _ => None,
    };

    // (相对路径, 行号, 截断后的行内容)；并行遍历结束后按路径+行号排序输出。
    let hits: Mutex<Vec<(String, usize, String)>> = Mutex::new(Vec::new());
    let total_bytes = AtomicUsize::new(0);
    let scanned_files = AtomicUsize::new(0);
    let stopped = AtomicBool::new(false);
    let truncated = AtomicBool::new(false);

    walker(root).build_parallel().run(|| {
        let re = &re;
        let gm = &gm;
        let hits = &hits;
        let total_bytes = &total_bytes;
        let scanned_files = &scanned_files;
        let stopped = &stopped;
        let truncated = &truncated;
        Box::new(move |result| {
            if stopped.load(Ordering::Relaxed) {
                return ignore::WalkState::Quit;
            }
            let Ok(entry) = result else { return ignore::WalkState::Continue };
            let Some(ft) = entry.file_type() else { return ignore::WalkState::Continue };
            if !ft.is_file() {
                return ignore::WalkState::Continue;
            }
            let path = entry.path();
            if let Some(g) = gm {
                let rel = path.strip_prefix(root).unwrap_or(path);
                let rel_s = rel.to_string_lossy().replace('\\', "/");
                if !g.is_match(&rel_s) && !g.is_match(path) {
                    return ignore::WalkState::Continue;
                }
            }
            // Skip obvious binaries quickly.
            let Ok(meta) = entry.metadata() else { return ignore::WalkState::Continue };
            if meta.len() > 2 * 1024 * 1024 {
                return ignore::WalkState::Continue;
            }
            // 先计数再读:避免实际读取的文件数超过上限一个
            if scanned_files.fetch_add(1, Ordering::Relaxed) + 1 > 20_000 {
                stopped.store(true, Ordering::Relaxed);
                return ignore::WalkState::Quit;
            }
            // 先去头部嗅探二进制，避免把整份 PNG/字体/压缩包读进内存再做 UTF-8 校验。
            let Some(text) = read_text_file(path, meta.len()) else {
                return ignore::WalkState::Continue;
            };
            let rel_s = path
                .strip_prefix(root)
                .unwrap_or(path)
                .to_string_lossy()
                .replace('\\', "/");
            for (i, line) in text.lines().enumerate() {
                if !re.is_match(line) {
                    continue;
                }
                let hit_text = truncate(line, 220);
                let mut out = hits.lock().unwrap_or_else(|e| e.into_inner());
                // 绝对上限:条数或总字节任一触顶即停,防宽 pattern 撑爆上下文。
                let cost = rel_s.len() + hit_text.len() + 16;
                if out.len() >= ABS_MAX_HITS
                    || out.len() >= max_results
                    || total_bytes.load(Ordering::Relaxed) + cost > ABS_MAX_BYTES
                {
                    truncated.store(true, Ordering::Relaxed);
                    stopped.store(true, Ordering::Relaxed);
                    return ignore::WalkState::Quit;
                }
                total_bytes.fetch_add(cost, Ordering::Relaxed);
                out.push((rel_s.clone(), i + 1, hit_text));
                if out.len() >= ABS_MAX_HITS || out.len() >= max_results {
                    // 已经攒满上限：到此为止；是否 truncated 由后续是否再撞见匹配决定，
                    // 为保守起见这里直接标记，调用方会看到提示。
                    truncated.store(true, Ordering::Relaxed);
                    stopped.store(true, Ordering::Relaxed);
                    return ignore::WalkState::Quit;
                }
            }
            ignore::WalkState::Continue
        })
    });

    let mut raw = hits.into_inner().unwrap_or_else(|e| e.into_inner());
    raw.sort_by(|a, b| a.0.cmp(&b.0).then(a.1.cmp(&b.1)));
    let truncated = truncated.load(Ordering::Relaxed);
    let hits: Vec<String> = raw
        .into_iter()
        .map(|(rel, line, text)| format!("{rel}:{line}:{text}"))
        .collect();

    let mut model = if hits.is_empty() {
        format!("No matches for `{pattern}` under {}", root.display())
    } else {
        format!("{} matches for `{pattern}`:\n", hits.len())
    };
    for h in hits.iter() {
        model.push_str("  ");
        model.push_str(h);
        model.push('\n');
    }
    if truncated {
        model.push_str(&format!(
            "… [truncated: result limit reached (max_results={max_results}, absolute cap {ABS_MAX_HITS} hits / {ABS_MAX_BYTES} bytes); narrow the pattern or path to continue]\n"
        ));
    }

    Ok(ToolOutcome {
        ok: true,
        title: format!("Grep `{pattern}` · {} matches", hits.len()),
        display: DisplayKind::Plain(model.clone()),
        for_model: model,
    })
}

/// 读取文本文件：先嗅探头部 4KB，遇 NUL 直接判定为二进制跳过（大 PNG / 字体 /
/// 压缩包不再整份读进内存做 UTF-8 校验）；剩余内容读完后必须整体是合法 UTF-8。
fn read_text_file(path: &Path, len: u64) -> Option<String> {
    use std::io::Read;
    const HEAD: usize = 4096;
    let mut f = std::fs::File::open(path).ok()?;
    let mut head = [0u8; HEAD];
    let mut n = 0usize;
    while n < HEAD {
        match f.read(&mut head[n..]) {
            Ok(0) => break,
            Ok(k) => n += k,
            Err(_) => return None,
        }
    }
    if head[..n].contains(&0) {
        return None;
    }
    let mut buf = Vec::with_capacity(len.min(2 * 1024 * 1024) as usize);
    buf.extend_from_slice(&head[..n]);
    f.read_to_end(&mut buf).ok()?;
    String::from_utf8(buf).ok()
}

fn truncate(s: &str, n: usize) -> String {
    let mut out = String::new();
    for (i, c) in s.chars().enumerate() {
        if i >= n {
            out.push('…');
            break;
        }
        out.push(c);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 工作区根不是 git 仓库时，也要剪掉 node_modules / target / .git 这类重目录，
    /// 且调用方显式指进这些目录时仍能搜到。
    #[test]
    fn walk_skips_heavy_dirs_unless_targeted() {
        let dir = std::env::temp_dir().join("parable-test-glob-heavy");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("node_modules/pkg")).unwrap();
        std::fs::create_dir_all(dir.join("target/debug")).unwrap();
        std::fs::create_dir_all(dir.join(".git/objects")).unwrap();
        std::fs::create_dir_all(dir.join("src")).unwrap();
        std::fs::write(dir.join("node_modules/pkg/three.js"), "x").unwrap();
        std::fs::write(dir.join("target/debug/three.js"), "x").unwrap();
        std::fs::write(dir.join(".git/objects/three.js"), "x").unwrap();
        std::fs::write(dir.join("src/three.js"), "x").unwrap();

        let out = glob(&dir, "**/*three*.js").unwrap();
        assert!(out.for_model.contains("src/three.js"), "{}", out.for_model);
        assert!(!out.for_model.contains("node_modules"), "{}", out.for_model);
        assert!(!out.for_model.contains("target/"), "{}", out.for_model);
        assert!(!out.for_model.contains(".git/"), "{}", out.for_model);

        // 显式把 path 指进 node_modules 时照常可搜
        let out = glob(&dir.join("node_modules"), "**/*.js").unwrap();
        assert!(out.for_model.contains("pkg/three.js"), "{}", out.for_model);

        let g = grep(&dir, "x", None, false, 10).unwrap();
        assert!(g.for_model.contains("src/three.js"), "{}", g.for_model);
        assert!(!g.for_model.contains("node_modules"), "{}", g.for_model);
        assert!(!g.for_model.contains("target/"), "{}", g.for_model);
    }

    #[test]
    fn grep_finds_lines() {
        let dir = std::env::temp_dir().join("parable-test-grep");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("a.txt"), "hello world\nsecond line\n").unwrap();
        let out = grep(&dir, "world", None, false, 10).unwrap();
        assert!(out.for_model.contains("a.txt:1"));
        assert!(out.ok);
    }

    /// P2 上限：超过 max_results 即截断，并在结果尾注明 truncated。
    #[test]
    fn grep_caps_hits_and_notes_truncation() {
        let dir = std::env::temp_dir().join("parable-test-grep-cap");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let mut body = String::new();
        for i in 0..6000 {
            body.push_str(&format!("needle {i}\n"));
        }
        std::fs::write(dir.join("a.txt"), &body).unwrap();
        let out = grep(&dir, "needle", None, false, 200).unwrap();
        assert!(out.for_model.starts_with("200 matches"), "capped at max_results");
        assert!(out.for_model.contains("[truncated"), "must note truncation");
    }

    /// P2 上限：CJK 行截到 220 字符≈660 字节，累计总字节超 2MB 时即使条数
    /// 未到绝对上限也必须停——防宽 pattern 把上下文撑爆。
    #[test]
    fn grep_byte_cap_truncates_wide_matches() {
        let dir = std::env::temp_dir().join("parable-test-grep-bytes");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let line = "针".repeat(220); // 660 bytes
        for f in 0..2 {
            let mut body = String::new();
            for _ in 0..2000 {
                body.push_str(&line);
                body.push('\n');
            }
            // 单文件 1.32MB < 2MB（不会被单文件上限跳过），两文件合计 > 2MB
            std::fs::write(dir.join(format!("f{f}.txt")), body).unwrap();
        }
        let out = grep(&dir, "针", None, false, 5000).unwrap();
        assert!(out.for_model.contains("[truncated"), "byte cap must fire");
    }
}