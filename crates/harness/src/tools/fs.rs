//! Filesystem tools: read, write, edit, list. Path resolution is the security
//! boundary — everything funnels through [`resolve_within`].

use super::*;
use std::path::{Path, PathBuf};

const MAX_READ_LINES: u64 = 20000;
const MAX_LINE_BYTES: usize = 4000;

/// Turn a caller-supplied path into an absolute path inside the workspace.
/// Rejects `..` escapes and symlink escapes.
pub fn resolve_within(workspace: &Path, raw: &str) -> Result<PathBuf, HarnessError> {
    if raw.is_empty() {
        return Err(HarnessError::Tool("path must not be empty".into()));
    }
    // PATH-5：原始入参先查尾点 / 尾空格。下面的 trim 会先剥掉尾空格，等到
    // 分量校验时已经看不到，必须在 trim 之前拦。
    for seg in raw.split(|c: char| c == '/' || c == '\\') {
        if seg == "." || seg == ".." {
            continue;
        }
        if seg.ends_with('.') || seg.ends_with(' ') {
            return Err(HarnessError::Tool(format!(
                "拒绝尾部带点号或空格的路径分量 `{seg}`（Win32 会静默剥离尾缀）"
            )));
        }
    }
    let raw = raw.trim();
    let candidate = if Path::new(raw).is_absolute() {
        PathBuf::from(raw)
    } else {
        workspace.join(raw)
    };

    // Normalize without requiring the file to exist.
    let normalized = normalize(&candidate);

    // Reject anything that climbs out of the workspace via `..`.
    // C-12：组件级前缀比较与 permission 网关共用同一套 Windows 大小写口径。
    let ws_norm = normalize(&workspace.to_path_buf());
    if !crate::permission::lexical_inside(&ws_norm, &normalized) {
        // Allow absolute paths outside the workspace only if the caller passes
        // them explicitly and the permission layer has been consulted; still we
        // flag the escape here so the agent cannot silently wander the disk.
        return Err(HarnessError::Tool(format!(
            "path {raw} resolves outside the workspace ({}); use a path inside {} ",
            normalized.display(),
            ws_norm.display()
        )));
    }

    // PATH-4 / PATH-5：ADS 冒号、尾点尾空格、Windows 保留名在入口分量上拒绝。
    validate_normalized(&normalized)?;

    // PATH-10（fail-closed）：根目录真实路径必须可解析。旧实现把
    // `workspace.canonicalize().ok()` 的结果当成「要不要做链接复核」的开关，
    // 根在那一刻 canonicalize 失败（权限、路径被占用、网络盘抖动、根尚未
    // 创建、根上有损坏重解析点）就整段跳过复核，只剩纯词汇判定——越界
    // 符号链接 / junction 由此通过。现在根不可解析时明确拒绝，不再静默放行。
    let ws_real = resolve_root_real(workspace, "工作区根目录")?;
    // 从完整路径向上找最长已存在前缀,canonicalize 后校验仍在工作区内。
    // 只检查最终路径会漏掉中间目录里的 symlink/junction——最终分量还不存在
    // 时 canonicalize 会失败,逃逸就藏在这个盲区里。逐级上探(用
    // symlink_metadata,不跟随链接)能拦住任何已存在中间分量的链接逃逸,
    // 包括目标不可达的悬空链接。候选整条路径尚不存在(新建文件)时上探到
    // 根仍无已存在分量,直接放行——「不存在」不按「不可解析」处理。
    check_symlink_against_root(
        &ws_real,
        &normalized,
        &format!("path {raw} escapes the workspace through a symlink or junction"),
        &format!("path {raw} contains an unresolvable symlink escaping the workspace"),
    )?;
    Ok(normalized)
}

/// Resolve a caller-supplied path, admitting it when it sits inside the
/// workspace **or** inside one of the extra allowed roots (CLI `--add-dir`).
/// Relative paths are still anchored to the workspace; only absolute paths may
/// land in an extra root. `..` escapes and symlink escapes are rejected the
/// same way as [`resolve_within`].
pub fn resolve_within_roots(
    workspace: &Path,
    roots: &[PathBuf],
    raw: &str,
) -> Result<PathBuf, HarnessError> {
    match resolve_within(workspace, raw) {
        Ok(p) => Ok(p),
        Err(ws_err) => {
            let raw = raw.trim();
            if !Path::new(raw).is_absolute() || roots.is_empty() {
                return Err(ws_err);
            }
            let normalized = normalize(&PathBuf::from(raw));
            validate_normalized(&normalized)?;
            for root in roots {
                let root_norm = normalize(root);
                if !crate::permission::lexical_inside(&root_norm, &normalized) {
                    continue;
                }
                // PATH-10（fail-closed）：追加目录同样必须可解析；解析失败
                // 不再跳过链接复核直接放行。
                let root_real = resolve_root_real(root, "追加目录")?;
                check_symlink_against_root(
                    &root_real,
                    &normalized,
                    &format!("path {raw} escapes an added directory through a symlink or junction"),
                    &format!("path {raw} contains an unresolvable symlink escaping an added directory"),
                )?;
                return Ok(normalized);
            }
            Err(ws_err)
        }
    }
}

/// 展开 `~` / `~/...` 为用户主目录（Windows 用 USERPROFILE，其余 HOME）。
/// 只做开头替换，不解析其它 shell 语法；无法取得主目录时原样返回。
pub fn expand_tilde(raw: &str) -> String {
    let t = raw.trim();
    if let Some(rest) = t.strip_prefix("~/").or_else(|| t.strip_prefix("~\\")) {
        if let Some(home) = std::env::var_os("USERPROFILE").or_else(|| std::env::var_os("HOME")) {
            return PathBuf::from(home).join(rest).to_string_lossy().into_owned();
        }
    }
    t.to_string()
}

fn reject_trailing_dot_space(raw: &str) -> Result<(), HarnessError> {
    for seg in raw.split(|c: char| c == '/' || c == '\\') {
        if seg == "." || seg == ".." {
            continue;
        }
        if seg.ends_with('.') || seg.ends_with(' ') {
            return Err(HarnessError::Tool(format!(
                "拒绝尾部带点号或空格的路径分量 `{seg}`（Win32 会静默剥离尾缀）"
            )));
        }
    }
    Ok(())
}

/// 写类文件工具（write_file / edit_file）的路径解析：工作区/追加目录内走
/// 原安全闸门；**显式给出的绝对路径**（含 `~/...` 展开）可以落在工作区外，
/// 但返回 `outside = true`，调用方必须走不可跳过的用户确认后再写入。
/// 相对路径与 `..` 逃逸仍按原规则硬拒。
pub fn resolve_write_target(
    workspace: &Path,
    roots: &[PathBuf],
    raw: &str,
) -> Result<(PathBuf, bool), HarnessError> {
    let raw = expand_tilde(raw);
    if raw.is_empty() {
        return Err(HarnessError::Tool("path must not be empty".into()));
    }
    match resolve_within_roots(workspace, roots, &raw) {
        Ok(p) => Ok((p, false)),
        Err(ws_err) => {
            if !Path::new(&raw).is_absolute() {
                return Err(ws_err);
            }
            // 显式绝对路径落到工作区外：仍做分量级安全校验（尾点/空格、
            // Windows 保留名、ADS 冒号），但不做 symlink 根约束——用户会在
            // 权限面板看到完整解析后的目标路径并明确确认。
            reject_trailing_dot_space(&raw)?;
            let normalized = normalize(&PathBuf::from(&raw));
            validate_normalized(&normalized)?;
            Ok((normalized, true))
        }
    }
}

fn normalize(p: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for comp in p.components() {
        use std::path::Component::*;
        match comp {
            CurDir => {}
            ParentDir => {
                out.pop();
            }
            other => out.push(other.as_os_str()),
        }
    }
    out
}

/// PATH-4 / PATH-5：入口分量校验。
/// - 含 `:` 的普通分量拒绝（NTFS 备用数据流 `文件:流名`）；盘符是 `Prefix`
///   分量，不会进到这里。
/// - 尾部点号 / 空格拒绝（Win32 会静默剥离尾缀，落到另一个既有文件上）。
/// - 命中 Windows 保留设备名拒绝（复用 `is_windows_reserved_name`）。
fn validate_normal_component(c: &std::ffi::OsStr) -> Result<(), HarnessError> {
    let name = c.to_string_lossy();
    if name.contains(':') {
        return Err(HarnessError::Tool(format!(
            "拒绝包含冒号的路径分量 `{name}`（NTFS 备用数据流 ADS 未放行）"
        )));
    }
    if name.ends_with('.') || name.ends_with(' ') {
        return Err(HarnessError::Tool(format!(
            "拒绝尾部带点号或空格的路径分量 `{name}`（Win32 会静默剥离尾缀）"
        )));
    }
    if is_windows_reserved_name(&name) {
        return Err(HarnessError::Tool(format!(
            "拒绝 Windows 保留设备名分量 `{name}`"
        )));
    }
    Ok(())
}

fn validate_normalized(p: &Path) -> Result<(), HarnessError> {
    for comp in p.components() {
        if let std::path::Component::Normal(c) = comp {
            validate_normal_component(c)?;
        }
    }
    Ok(())
}

/// PATH-10：解析根目录的真实路径（fail-closed）。
///
/// 先对 `root` 本身做 `canonicalize`；失败时逐级上探最长已存在前缀。只有
/// root 自身真实存在且可解析，才返回其 canonicalize 结果作为包含判定的
/// 基准。root 尚未落盘、被移走、路径上有损坏重解析点，或因权限 / 占用 /
/// 网络盘抖动无法解析时，按安全默认拒绝，不再静默跳过链接复核。
fn resolve_root_real(root: &Path, label: &str) -> Result<PathBuf, HarnessError> {
    let unresolvable = || {
        HarnessError::Tool(format!(
            "{label}无法解析，已按安全默认拒绝该路径"
        ))
    };
    if let Ok(real) = root.canonicalize() {
        return Ok(real);
    }
    let mut probe = root.to_path_buf();
    while std::fs::symlink_metadata(&probe).is_err() {
        if !probe.pop() {
            return Err(unresolvable());
        }
    }
    // 最长已存在前缀严格高于 root：root 本身不存在（尚未创建 / 已被移走）。
    if probe != root {
        return Err(unresolvable());
    }
    probe.canonicalize().map_err(|_| unresolvable())
}

/// PATH-10：以 `root_real` 为基准，对候选路径逐级上探最长已存在前缀做
/// 符号链接 / junction 复核（与 `git.rs::check_within` 同一口径）。
///
/// - 候选整条路径都不存在（新建文件）→ 放行；不把「不存在」当成「不可解析」；
/// - 已存在前缀 canonicalize 后落在 `root_real` 内 → 放行；
/// - 已存在分量是无法跟随的链接（悬空 / 损坏重解析点）→ 拒绝；
/// - 真实落点越出 `root_real` → 拒绝。
fn check_symlink_against_root(
    root_real: &Path,
    normalized: &Path,
    escape_msg: &str,
    dangling_msg: &str,
) -> Result<(), HarnessError> {
    let mut probe = normalized.to_path_buf();
    loop {
        match std::fs::symlink_metadata(&probe) {
            Ok(_) => {
                let real = probe
                    .canonicalize()
                    .map_err(|_| HarnessError::Tool(dangling_msg.into()))?;
                if !real.starts_with(root_real) {
                    return Err(HarnessError::Tool(escape_msg.into()));
                }
                break; // 最长已存在前缀检查完毕
            }
            Err(_) => {
                if !probe.pop() {
                    break;
                }
            }
        }
    }
    Ok(())
}

/// Windows 保留设备名（不区分大小写）：`CON PRN AUX NUL COM1..COM9 LPT1..LPT9`。
/// 比较前取主名（扩展名之前的部分）。`server.rs` 的 `sanitize_filename` 与
/// 路径入口校验共用这一份清单，避免两处各写一份。
pub fn is_windows_reserved_name(name: &str) -> bool {
    const RESERVED: [&str; 22] = [
        "CON", "PRN", "AUX", "NUL",
        "COM1", "COM2", "COM3", "COM4", "COM5", "COM6", "COM7", "COM8", "COM9",
        "LPT1", "LPT2", "LPT3", "LPT4", "LPT5", "LPT6", "LPT7", "LPT8", "LPT9",
    ];
    let stem = name.split('.').next().unwrap_or(name).trim();
    RESERVED.contains(&stem.to_ascii_uppercase().as_str())
}

/// Path resolution for the read-only tools (`read_file` / `list_dir` / `glob` /
/// `grep`). The permission layer already whitelists those tools in every mode,
/// so an explicitly absolute path may point outside the workspace — reading a
/// config file or a log elsewhere on the disk is the point. Relative paths
/// still anchor to the workspace and keep every containment check, and `..`
/// segments are normalized away either way. Write tools must keep using
/// [`resolve_within`].
pub fn resolve_readonly(workspace: &Path, raw: &str) -> Result<PathBuf, HarnessError> {
    let expanded = expand_tilde(raw);
    let raw = expanded.trim();
    if raw.is_empty() {
        return Err(HarnessError::Tool("path must not be empty".into()));
    }
    if Path::new(raw).is_absolute() {
        Ok(normalize(&PathBuf::from(raw)))
    } else {
        resolve_within(workspace, raw)
    }
}

fn rel_display(workspace: &Path, path: &Path) -> String {
    path.strip_prefix(workspace)
        .unwrap_or(path)
        .to_string_lossy()
        .replace('\\', "/")
}

pub fn read_file(path: &Path, offset: u64, limit: u64) -> Result<ToolOutcome, HarnessError> {
    let meta = std::fs::metadata(path).map_err(|e| {
        if e.kind() == std::io::ErrorKind::NotFound {
            HarnessError::NotFound(path.display().to_string())
        } else {
            HarnessError::Io(e)
        }
    })?;
    if meta.is_dir() {
        return Err(HarnessError::Tool(format!(
            "{} is a directory; use list_dir",
            path.display()
        )));
    }
    if meta.len() > 8 * 1024 * 1024 {
        return Err(HarnessError::Tool(format!(
            "{} is {} bytes; too large to read whole",
            path.display(),
            meta.len()
        )));
    }
    // 先读字节嗅探二进制,再解码:直接 read_to_string 会把两种失败混在
    // 一起,模型分不清该换工具还是该转码。
    let bytes = std::fs::read(path).map_err(|e| {
        if e.kind() == std::io::ErrorKind::NotFound {
            HarnessError::NotFound(path.display().to_string())
        } else {
            HarnessError::Io(e)
        }
    })?;
    if looks_binary(&bytes) {
        return Err(HarnessError::Tool(format!(
            "{} looks like a binary file ({} bytes); use `bash` (file/hexdump/strings) instead of read_file",
            path.display(),
            bytes.len()
        )));
    }
    let text = String::from_utf8(bytes).map_err(|_| {
        HarnessError::Tool(format!(
            "cannot decode {} as UTF-8; try `bash` with `iconv -f <encoding> -t utf-8 {{file}} | head`",
            path.display()
        ))
    })?;

    let all: Vec<&str> = text.lines().collect();
    let total = all.len() as u64;
    let start = (offset.saturating_sub(1)) as usize;
    let end = (start + limit.min(MAX_READ_LINES) as usize).min(all.len());
    let lines: Vec<(u64, String)> = (start..end)
        .map(|i| {
            let mut s = all[i].to_string();
            if s.len() > MAX_LINE_BYTES {
                // String::truncate 只能在字符边界上切,直接给字节数会 panic;
                // 回退到最近的边界,极端情况按 lossy 处理。
                let mut cut = MAX_LINE_BYTES;
                while cut > 0 && !s.is_char_boundary(cut) {
                    cut -= 1;
                }
                if cut == 0 {
                    s = String::from_utf8_lossy(&s.as_bytes()[..MAX_LINE_BYTES.min(s.len())])
                        .into_owned();
                } else {
                    s.truncate(cut);
                }
                s.push('…');
            }
            ((i + 1) as u64, s)
        })
        .collect();

    let shown = lines.len();
    let mut model = format!(
        "{} — showing lines {}-{} of {total}\n",
        path.display(),
        start + 1,
        end
    );
    for (n, l) in &lines {
        model.push_str(&format!("{n:>6}\t{l}\n"));
    }
    if end < total as usize {
        model.push_str(&format!(
            "\n… {remaining} more lines. Re-read with offset={next} to continue.",
            remaining = total as usize - end,
            next = end + 1
        ));
    }

    Ok(ToolOutcome {
        ok: true,
        title: format!("Read {} · {total} lines", path.file_name().and_then(|f| f.to_str()).unwrap_or("?")),
        display: DisplayKind::FileRead {
            path: rel_display(Path::new(""), path),
            lines,
            total,
        },
        for_model: model,
    })
    .map(|mut o| {
        if shown == 0 {
            // 区分"文件确实为空"与"请求区间为空":后者给出行数与合法
            // offset 范围,避免模型把翻过头当成空文件。
            o.for_model = if total == 0 {
                format!("{} is empty", path.display())
            } else {
                format!(
                    "{} has {total} lines; the requested range is empty — use offset in 1..={total}",
                    path.display()
                )
            };
        }
        o
    })
}

/// 简单二进制嗅探:头部样本里出现 NUL 或控制字节(排除常见空白)占比过高
/// 即判为二进制,避免把 .png/.dll 当文本硬读。
fn looks_binary(bytes: &[u8]) -> bool {
    const SAMPLE: usize = 8192;
    let sample = &bytes[..bytes.len().min(SAMPLE)];
    if sample.contains(&0u8) {
        return true;
    }
    if sample.is_empty() {
        return false;
    }
    let ctrl = sample
        .iter()
        .filter(|&&b| b < 9 || (14..=31).contains(&b) || b == 127)
        .count();
    // 允许 \t \n \v \f \r(9-13);控制字节超过 10% 基本不是文本
    ctrl * 10 > sample.len()
}

/// 写盘前的纵深复核（TOCTOU，P3）：resolve_within 的 symlink/junction 校验
/// 发生在授权与读取之前——授权等待期间目标路径可能被换成链接。落盘前用
/// `symlink_metadata`（**不跟随**）再查一次：最终分量是 symlink/junction
/// 即拒绝。Windows 上 junction 是目录 reparse point，`is_symlink()` 不一定
/// 为真，所以同时检查 FILE_ATTRIBUTE_REPARSE_POINT 才能两种都拦住。
/// 这是纵深补丁，主校验仍是 resolve_within。
fn reject_symlink_target(path: &Path) -> Result<(), HarnessError> {
    if let Ok(meta) = std::fs::symlink_metadata(path) {
        #[cfg(windows)]
        {
            use std::os::windows::fs::MetadataExt;
            const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x0400;
            if meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
                return Err(HarnessError::Tool(format!(
                    "拒绝写入 {}：落盘前复核发现目标是 symlink/junction（写盘前被替换？），已阻止",
                    path.display()
                )));
            }
        }
        if meta.file_type().is_symlink() {
            return Err(HarnessError::Tool(format!(
                "拒绝写入 {}：落盘前复核发现目标是 symlink（写盘前被替换？），已阻止",
                path.display()
            )));
        }
    }
    Ok(())
}

pub fn write_file(path: &Path, content: &str) -> Result<ToolOutcome, HarnessError> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    // TOCTOU 纵深复核：创建/覆盖前确认最终分量不是链接
    reject_symlink_target(path)?;
    let existed = path.exists();
    // PATH-3：旧文件不是合法 UTF-8 时不再静默把基线吞成空串——与 edit_file
    // 口径一致，明确拒绝覆盖（行为变更：以前会按 UTF-8 静默覆盖）。
    let old = if existed {
        std::fs::read_to_string(path).map_err(|_| {
            HarnessError::Tool(format!(
                "{} 原文件非 UTF-8，无法安全覆盖；请用 bash（iconv 等）处理",
                path.display()
            ))
        })?
    } else {
        String::new()
    };
    // PATH-2：工作区文本写入走原子落盘（同目录 tmp + rename，失败有 .bak 还原）。
    crate::atomic_write(path, content.as_bytes())?;
    let (added, removed, lines) = diff_lines(&old, content);
    Ok(ToolOutcome {
        ok: true,
        title: format!(
            "{} {} · +{added} -{removed}",
            if existed { "Wrote" } else { "Created" },
            path.file_name().and_then(|f| f.to_str()).unwrap_or("?"),
        ),
        display: DisplayKind::FileDiff {
            path: rel_display(Path::new(""), path),
            lines,
            added,
            removed,
        },
        for_model: format!(
            "{} {} ({} bytes)",
            if existed { "Overwrote" } else { "Created" },
            path.display(),
            content.len()
        ),
    })
}

pub fn edit_file(
    path: &Path,
    old: &str,
    new: &str,
    replace_all: bool,
) -> Result<ToolOutcome, HarnessError> {
    // 防御:空 old_string 在 matches("") 里处处命中,等于全文替换。
    // mod.rs 已在入口拦截,这里兜底。
    if old.is_empty() {
        return Err(HarnessError::Tool(
            "`old_string` must not be empty; use write_file to replace a whole file".into(),
        ));
    }
    let text = std::fs::read_to_string(path).map_err(|_| {
        HarnessError::NotFound(format!("{} (cannot read it to edit)", path.display()))
    })?;
    let occurrences = text.matches(old).count();
    if occurrences == 0 {
        return Err(HarnessError::Tool(format!(
            "old_string was not found in {} — the file may have changed; read it again",
            path.display()
        )));
    }
    if occurrences > 1 && !replace_all {
        return Err(HarnessError::Tool(format!(
            "old_string appears {occurrences} times in {}; make it unique or set replace_all=true",
            path.display()
        )));
    }
    let updated = if replace_all {
        text.replace(old, new)
    } else {
        text.replacen(old, new, 1)
    };
    // TOCTOU 纵深复核：read_to_string 跟随了链接能读到内容，但写回会打穿
    // 链接指向的外部文件——落盘前确认最终分量不是链接。
    reject_symlink_target(path)?;
    // PATH-2：原子落盘，避免并发写交错 / 中断留下截断半成品。
    crate::atomic_write(path, updated.as_bytes())?;
    let (added, removed, lines) = diff_lines(&text, &updated);
    Ok(ToolOutcome {
        ok: true,
        title: format!(
            "Edited {} · +{added} -{removed}",
            path.file_name().and_then(|f| f.to_str()).unwrap_or("?")
        ),
        display: DisplayKind::FileDiff {
            path: rel_display(Path::new(""), path),
            lines,
            added,
            removed,
        },
        for_model: format!(
            "Edited {} (+{added} -{removed})",
            path.display(),
        ),
    })
}

pub fn list_dir(path: &Path) -> Result<ToolOutcome, HarnessError> {
    const MAX_ENTRIES: usize = 500;
    let mut entries: Vec<(String, u64, bool)> = Vec::new();
    for e in std::fs::read_dir(path)? {
        let e = e?;
        let name = e.file_name().to_string_lossy().to_string();
        if name == ".git" {
            continue;
        }
        let meta = e.metadata().ok();
        let is_dir = meta.as_ref().map(|m| m.is_dir()).unwrap_or(false);
        let size = meta.as_ref().map(|m| m.len()).unwrap_or(0);
        entries.push((name, size, is_dir));
    }
    entries.sort_by(|a, b| (!a.2, &a.0).cmp(&(!b.2, &b.0)));

    // 无上限目录(node_modules 之类)一次性倾倒会撑爆上下文,只展示前
    // MAX_ENTRIES 条,超出部分提示换工具。
    let total = entries.len();
    let mut model = format!("Directory {} ({} entries):\n", path.display(), total);
    let mut lines = Vec::new();
    for (name, size, is_dir) in entries.iter().take(MAX_ENTRIES) {
        let line = if *is_dir {
            format!("{name}/")
        } else {
            format!("{name}  ({size} B)")
        };
        model.push_str(&format!("  {line}\n"));
        lines.push((lines.len() as u64 + 1, line));
    }
    if total > MAX_ENTRIES {
        model.push_str(&format!(
            "… and {} more (use glob or narrow the path)\n",
            total - MAX_ENTRIES
        ));
    }

    Ok(ToolOutcome {
        ok: true,
        title: format!("Listed {} · {} entries", path.display(), entries.len()),
        display: DisplayKind::Plain(model.clone()),
        for_model: model,
    })
}

// ------------------------------------------------------------------ diff

pub fn diff_lines(old: &str, new: &str) -> (usize, usize, Vec<DiffLine>) {
    diff_lines_ex(old, new, true)
}

/// `compact = false` 时保留全部行（改动审查视图要展示完整文件）。
pub fn diff_lines_ex(old: &str, new: &str, compact: bool) -> (usize, usize, Vec<DiffLine>) {
    use similar::{ChangeTag, TextDiff};
    let diff = TextDiff::from_lines(old, new);
    let mut added = 0usize;
    let mut removed = 0usize;
    let mut out = Vec::new();
    // 两侧行号各自独立游标:Delete 只推进旧文件,Insert 只推进新文件,
    // Equal 两侧都推进。此前用全局序号当行号,改动后全错位。
    let mut old_no = 0u64;
    let mut new_no = 0u64;
    for change in diff.iter_all_changes() {
        let (sign, o, n) = match change.tag() {
            ChangeTag::Delete => {
                removed += 1;
                old_no += 1;
                ('-', Some(old_no), None)
            }
            ChangeTag::Insert => {
                added += 1;
                new_no += 1;
                ('+', None, Some(new_no))
            }
            ChangeTag::Equal => {
                old_no += 1;
                new_no += 1;
                (' ', Some(old_no), Some(new_no))
            }
        };
        let mut text = change.value().to_string();
        if text.ends_with('\n') {
            text.pop();
        }
        out.push(DiffLine {
            sign,
            old_no: o,
            new_no: n,
            text,
        });
    }
    // Collapse long runs of unchanged lines to keep the card readable.
    if compact {
        (added, removed, compact_diff(out))
    } else {
        (added, removed, out)
    }
}

fn compact_diff(lines: Vec<DiffLine>) -> Vec<DiffLine> {
    const KEEP: usize = 3;
    let mut out = Vec::new();
    let mut i = 0;
    while i < lines.len() {
        if lines[i].sign == ' ' {
            let start = i;
            while i < lines.len() && lines[i].sign == ' ' {
                i += 1;
            }
            let run = &lines[start..i];
            if run.len() > KEEP * 2 {
                out.extend_from_slice(&run[..KEEP]);
                out.push(DiffLine {
                    sign: ' ',
                    old_no: None,
                    new_no: None,
                    text: format!("… {} unchanged lines …", run.len() - KEEP * 2),
                });
                out.extend_from_slice(&run[run.len() - KEEP..]);
            } else {
                out.extend_from_slice(run);
            }
        } else {
            out.push(lines[i].clone());
            i += 1;
        }
    }
    out
}

/// Human-readable diff preview used in the permission panel.
pub fn preview_diff(old: &str, new: &str, max_lines: usize) -> String {
    let (_, _, lines) = diff_lines(old, new);
    lines
        .iter()
        .filter(|l| l.sign != ' ')
        .take(max_lines)
        .map(|l| format!("{}{}", l.sign, l.text))
        .collect::<Vec<_>>()
        .join("\n")
}

/// Compute the diff an edit *would* make, without writing anything.
pub fn preview_replace(
    path: &Path,
    old: &str,
    new: &str,
    replace_all: bool,
) -> Result<String, HarnessError> {
    // 与 edit_file 相同的空串防御
    if old.is_empty() {
        return Err(HarnessError::Tool(
            "`old_string` must not be empty; use write_file to replace a whole file".into(),
        ));
    }
    let text = std::fs::read_to_string(path).map_err(|_| {
        HarnessError::NotFound(format!("{} (cannot read it to preview the edit)", path.display()))
    })?;
    let occurrences = text.matches(old).count();
    if occurrences == 0 {
        return Err(HarnessError::Tool(format!(
            "old_string was not found in {}",
            path.display()
        )));
    }
    if occurrences > 1 && !replace_all {
        return Err(HarnessError::Tool(format!(
            "old_string appears {occurrences} times in {}; make it unique or set replace_all=true",
            path.display()
        )));
    }
    let updated = if replace_all {
        text.replace(old, new)
    } else {
        text.replacen(old, new, 1)
    };
    Ok(preview_diff(&text, &updated, 200))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn write_target_allows_explicit_absolute_outside_with_flag() {
        let ws = std::env::temp_dir().join(format!("parable-test-wt-ws-{}", std::process::id()));
        let _ = std::fs::create_dir_all(&ws);
        let outside = std::env::temp_dir()
            .join(format!("parable-test-wt-outside-{}.txt", std::process::id()));
        let (p, is_out) = resolve_write_target(&ws, &[], &outside.to_string_lossy()).unwrap();
        assert!(is_out);
        assert!(p.ends_with(format!("parable-test-wt-outside-{}.txt", std::process::id())));

        let inside = ws.join("in.txt");
        let (p_in, is_in) = resolve_write_target(&ws, &[], &inside.to_string_lossy()).unwrap();
        assert!(!is_in);
        assert_eq!(p_in, normalize(&inside));

        // 相对路径 / .. 逃逸仍然硬拒，尾点分量仍然拒绝。
        assert!(resolve_write_target(&ws, &[], "../escape.txt").is_err());
        assert!(resolve_write_target(&ws, &[], "sub/../../escape.txt").is_err());
        let bad = std::env::temp_dir().join(format!("parable-bad-dot-{}.", std::process::id()));
        assert!(resolve_write_target(&ws, &[], &bad.to_string_lossy()).is_err());
    }

    #[test]
    fn readonly_expands_tilde_and_accepts_absolute() {
        let ws = std::env::temp_dir().join(format!("parable-test-ro-ws-{}", std::process::id()));
        let _ = std::fs::create_dir_all(&ws);
        let abs = std::env::temp_dir().join("parable-anywhere.txt");
        let p = resolve_readonly(&ws, &abs.to_string_lossy()).unwrap();
        assert_eq!(p, normalize(&abs));
        assert!(resolve_readonly(&ws, "rel.txt").unwrap().starts_with(&ws));
        let tilde = expand_tilde("~/notes.txt");
        if std::env::var_os("USERPROFILE").or_else(|| std::env::var_os("HOME")).is_some() {
            assert!(!tilde.starts_with('~'), "tilde should expand when HOME/USERPROFILE is set");
        }
    }

    #[test]
    fn blocks_escape() {
        let ws = std::env::temp_dir().join("parable-test-ws");
        std::fs::create_dir_all(&ws).unwrap();
        assert!(resolve_within(&ws, "../outside.txt").is_err());
        assert!(resolve_within(&ws, "ok.txt").is_ok());
        assert!(resolve_within(&ws, "a/../b.txt").is_ok());
    }

    #[test]
    fn roots_admit_extra_dir_and_reject_other_outside() {
        let ws = std::env::temp_dir().join("parable-test-roots-ws");
        let extra = std::env::temp_dir().join("parable-test-roots-extra");
        let other = std::env::temp_dir().join("parable-test-roots-other");
        std::fs::create_dir_all(&ws).unwrap();
        std::fs::create_dir_all(&extra).unwrap();
        std::fs::create_dir_all(&other).unwrap();
        let roots = vec![extra.clone()];
        // 工作区内照常放行。
        assert!(resolve_within_roots(&ws, &roots, "ok.txt").is_ok());
        // 追加目录内的绝对路径放行。
        let in_extra = extra.join("sub/f.txt");
        assert!(resolve_within_roots(&ws, &roots, &in_extra.to_string_lossy()).is_ok());
        // 既不在工作区、也不在追加目录内的绝对路径拒绝。
        let in_other = other.join("f.txt");
        assert!(resolve_within_roots(&ws, &roots, &in_other.to_string_lossy()).is_err());
        // 相对路径仍锚定工作区，不能借追加目录逃逸。
        assert!(resolve_within_roots(&ws, &roots, "../escape.txt").is_err());
    }

    #[test]
    fn rejects_when_root_unresolvable_fail_closed() {
        // PATH-10：根目录不存在 / 无法解析时必须 fail-closed 返回 Err，
        // 不能因根 canonicalize 失败而整段跳过链接复核、按纯词汇判定放行。
        let missing = std::env::temp_dir().join(format!(
            "parable-test-missing-root-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&missing);
        assert!(resolve_within(&missing, "new-file.txt").is_err());
        assert!(resolve_within_roots(&missing, &[], "new-file.txt").is_err());
    }

    #[test]
    fn new_file_allowed_and_outside_rejected_regression() {
        // 回归：正常根下，根内尚不存在的新文件仍放行（不存在 ≠ 不可解析），
        // 词汇越界路径仍被拒。
        let ws = std::env::temp_dir().join(format!(
            "parable-test-regression-{}",
            std::process::id()
        ));
        let outside = std::env::temp_dir().join(format!(
            "parable-test-regression-outside-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&ws);
        let _ = std::fs::remove_dir_all(&outside);
        std::fs::create_dir_all(&ws).unwrap();
        std::fs::create_dir_all(&outside).unwrap();
        assert!(resolve_within(&ws, "ok.txt").is_ok());
        assert!(resolve_within(&ws, "brand-new/nested/file.txt").is_ok());
        assert!(resolve_within(&ws, "../outside.txt").is_err());
        let in_other = outside.join("f.txt");
        assert!(resolve_within_roots(&ws, &[], &in_other.to_string_lossy()).is_err());
        let _ = std::fs::remove_dir_all(&ws);
        let _ = std::fs::remove_dir_all(&outside);
    }

    #[test]
    fn blocks_symlink_escape() {
        let ws = std::env::temp_dir().join("parable-test-symlink-ws");
        let _ = std::fs::remove_dir_all(&ws);
        std::fs::create_dir_all(&ws).unwrap();
        let outside = std::env::temp_dir().join("parable-test-symlink-outside");
        let _ = std::fs::remove_dir_all(&outside);
        std::fs::create_dir_all(&outside).unwrap();
        // 正常子目录仍然放行
        std::fs::create_dir_all(ws.join("real")).unwrap();
        assert!(resolve_within(&ws, "real/ok.txt").is_ok());
        // Windows 上构造 symlink/junction 需要特权或外部命令,断言只在
        // Unix 下运行(方向一致:工作区内 symlink 指向外部目录必须被拦)。
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(&outside, ws.join("link")).unwrap();
            // 最终分量不存在,逃逸藏在中间 symlink 里
            assert!(resolve_within(&ws, "link/escape.txt").is_err());
            // 链接本身也要拦
            assert!(resolve_within(&ws, "link").is_err());
        }
        let _ = std::fs::remove_dir_all(&ws);
        let _ = std::fs::remove_dir_all(&outside);
    }

    #[test]
    fn readonly_resolution_allows_absolute_outside() {
        let ws = std::env::temp_dir().join("parable-ws-ro");
        // An explicit absolute path elsewhere on the disk is fine for reads.
        let outside = std::env::temp_dir().join("elsewhere").join("f.txt");
        assert_eq!(
            resolve_readonly(&ws, &outside.to_string_lossy()).unwrap(),
            outside
        );
        // `..` segments are still flattened rather than trusted literally.
        assert_eq!(
            resolve_readonly(&ws, &format!("{}\\..\\elsewhere\\f.txt", ws.display())).unwrap(),
            outside
        );
        // Relative paths stay anchored: a `..` climb still lands inside the
        // temp parent here, but the workspace containment check still applies
        // through resolve_within for anything that escapes.
        assert!(resolve_readonly(&ws, "../deep-outside.txt").is_err());
        assert!(resolve_readonly(&ws, "").is_err());
    }

    #[test]
    fn edit_requires_unique_match() {
        let dir = std::env::temp_dir().join("parable-test-edit");
        std::fs::create_dir_all(&dir).unwrap();
        let f = dir.join("t.txt");
        std::fs::write(&f, "aa bb aa").unwrap();
        assert!(edit_file(&f, "aa", "cc", false).is_err());
        assert!(edit_file(&f, "aa", "cc", true).is_ok());
        assert_eq!(std::fs::read_to_string(&f).unwrap(), "cc bb cc");
    }

    #[test]
    fn diff_counts() {
        let (a, r, _) = diff_lines("a\nb\nc\n", "a\nB\nc\nd\n");
        assert_eq!(a, 2);
        assert_eq!(r, 1);
    }

    #[test]
    fn diff_line_numbers_track_both_sides() {
        let (_, _, lines) = diff_lines("a\nb\nc\n", "a\nB\nc\nd\n");
        // 期望语义:上下文 a 在旧1新1、c 在旧3新3;-b 在旧2;+B 在新2、+d 在新4。
        // 组内 Delete/Insert 的相对顺序是 similar 的实现细节,断言只看行号语义。
        let ctx: Vec<(u64, u64)> = lines
            .iter()
            .filter(|l| l.sign == ' ')
            .filter_map(|l| Some((l.old_no?, l.new_no?)))
            .collect();
        assert_eq!(ctx, vec![(1, 1), (3, 3)]);
        // 删除行只带旧行号,新增行只带新行号
        let del: Vec<u64> = lines.iter().filter(|l| l.sign == '-').filter_map(|l| l.old_no).collect();
        assert_eq!(del, vec![2]);
        let ins: Vec<u64> = lines.iter().filter(|l| l.sign == '+').filter_map(|l| l.new_no).collect();
        assert_eq!(ins, vec![2, 4]);
    }

    #[test]
    fn detects_binary_samples() {
        assert!(looks_binary(b"PNG\x00\x00\x01\x00"));
        assert!(!looks_binary(b"plain text with\nnewlines\tand tabs"));
        // 高比例控制字节也拦
        let many_ctrl: Vec<u8> = (0u8..=255).filter(|b| *b < 9 || (14u8..=31).contains(b)).collect();
        assert!(looks_binary(&many_ctrl));
        assert!(!looks_binary(b""));
    }

    #[test]
    fn rejects_ads_colon_in_component() {
        let ws = std::env::temp_dir().join("parable-test-ads-ws");
        std::fs::create_dir_all(&ws).unwrap();
        // PATH-4：`文件:流名` 的 NTFS ADS 写法在入口分量上拒绝。
        assert!(resolve_within(&ws, "notes.txt:secret").is_err());
        assert!(resolve_within(&ws, "sub/report.pdf:data").is_err());
        // 普通文件不受影响。
        assert!(resolve_within(&ws, "notes.txt").is_ok());
    }

    #[test]
    fn rejects_windows_reserved_and_trailing_dot_space() {
        let ws = std::env::temp_dir().join("parable-test-reserved-ws");
        std::fs::create_dir_all(&ws).unwrap();
        // PATH-5：保留设备名（不区分大小写，含扩展名变体）与尾点 / 尾空格拒绝。
        for bad in [
            "CON", "con", "CON.txt", "PRN", "aux", "NUL", "COM1", "com9", "LPT1", "lpt9",
            "report.", "data ",
        ] {
            assert!(resolve_within(&ws, bad).is_err(), "{bad} should be rejected");
        }
        // 普通名字不误伤。
        assert!(resolve_within(&ws, "contact.txt").is_ok());
        assert!(resolve_within(&ws, "common/foo.txt").is_ok());
    }

    #[test]
    fn reserved_device_names_recognized_case_insensitively() {
        for n in ["CON", "con", "Prn", "AUX", "nul", "COM1", "com9", "LPT3", "lpt9"] {
            assert!(is_windows_reserved_name(n), "{n} should be reserved");
        }
        // 带扩展名变体按主名判定
        assert!(is_windows_reserved_name("CON.txt"));
        assert!(is_windows_reserved_name("com1.log"));
        // 普通名字不误伤
        for n in ["console", "contact", "common", "readme", "COM10", "LPT20", "foo"] {
            assert!(!is_windows_reserved_name(n), "{n} should not be reserved");
        }
    }
}
